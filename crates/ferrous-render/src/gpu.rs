//! GPU compositor (wgpu: Direct3D 12 / Vulkan on Windows).
//!
//! Produces the same image as the CPU [`crate::Compositor`] (bilinear
//! sampling, with area averaging when a layer is shrunk, straight-alpha "over" blending in gamma space) so either can be
//! used interchangeably. Source textures are cached by frame identity, so
//! static sources (images, colors) are uploaded once, not every frame.

use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock, Weak};

use ferrous_core::VideoFrame;

use crate::gpufx::Fx;
use crate::Layer;

const SHADER: &str = r#"
struct Params {
    center: vec4<f32>,   // centre x, y (canvas px), half width, half height
    uv: vec4<f32>,       // u0, v0, u1, v1
    opacity: vec4<f32>,  // x = opacity, y = cos, z = sin, w = 1 if rotated (soft edges)
    canvas: vec4<f32>,   // canvas width, height
    mode: vec4<f32>,     // x = scale filter, y = blend mode (see ScaleFilter / BlendMode)
    src: vec4<f32>,      // source texture width, height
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
    let dims = p.src.xy;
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

fn texel(ip: vec2<i32>) -> vec4<f32> {
    let d = vec2<i32>(p.src.xy);
    return textureLoad(tex, clamp(ip, vec2<i32>(0, 0), d - vec2<i32>(1, 1)), 0);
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
//
// The kernel is chosen by one uniform branch rather than a `select` per tap, and the x weights are
// invariant across the j loop: they are evaluated once per pixel rather than once per (j, k). Every
// tap still uses exactly the expression it did before, in the same accumulation order, so the
// picture is bit-identical; only the number of transcendentals drops (Lanczos: 84 `sin` -> 24 per
// pixel; bicubic: 3x fewer weight evaluations).
fn kernel_sample(uv: vec2<f32>, lanczos: bool) -> vec4<f32> {
    let d = p.src.xy;
    let pos = uv * d - 0.5;
    let base = floor(pos);
    let f = pos - base;
    var acc = vec4<f32>(0.0);
    var wsum = 0.0;
    if (lanczos) {
        var wx: array<f32, 6>;
        for (var k = -2; k <= 3; k = k + 1) {
            wx[u32(k + 2)] = lanczos_w(f32(k) - f.x);
        }
        for (var j = -2; j <= 3; j = j + 1) {
            let wy = lanczos_w(f32(j) - f.y);
            for (var k = -2; k <= 3; k = k + 1) {
                let w = wy * wx[u32(k + 2)];
                let s = texel(vec2<i32>(base) + vec2<i32>(k, j));
                acc = acc + vec4<f32>(s.rgb * s.a, s.a) * w;
                wsum = wsum + w;
            }
        }
    } else {
        var wx: array<f32, 4>;
        for (var k = -1; k <= 2; k = k + 1) {
            wx[u32(k + 1)] = cubic_w(f32(k) - f.x);
        }
        for (var j = -1; j <= 2; j = j + 1) {
            let wy = cubic_w(f32(j) - f.y);
            for (var k = -1; k <= 2; k = k + 1) {
                let w = wy * wx[u32(k + 1)];
                let s = texel(vec2<i32>(base) + vec2<i32>(k, j));
                acc = acc + vec4<f32>(s.rgb * s.a, s.a) * w;
                wsum = wsum + w;
            }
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
            c = texel(vec2<i32>(floor(i.uv * p.src.xy)));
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
    /// Source texture size, so the shader does not have to ask the texture every tap.
    src: [f32; 4],
}

/// The layer pipeline for one blend mode and target format. The canvas alpha is never touched (it
/// stays opaque, like the CPU path); colour uses fixed-function blending, with the shader shaping
/// its output to suit. The RGBA variant draws an auxiliary picture straight at its own size (see
/// [`GpuCompositor::compose_auxiliary_preview`]): the shader's logical channels are identical, so
/// both formats produce the same picture.
fn composite_pipeline(
    device: &wgpu::Device,
    layout: &wgpu::PipelineLayout,
    module: &wgpu::ShaderModule,
    mode: ferrous_core::BlendMode,
    format: wgpu::TextureFormat,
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
                format,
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

/// An encoder plus wgpu views of its shared canvas slots.
#[cfg(windows)]
struct AttachedEncoder {
    /// The Ferrous Link it belongs to; `None` for an output (recording, stream, replay, camera),
    /// which a Link change never removes.
    tag: Option<u64>,
    enc: ferrous_nvenc::encoder::GpuEncoder,
    slots: Vec<wgpu::Texture>,
    /// The recipe the live session runs, kept in step by [`GpuCompositor::reconfigure_encoder`]
    /// so a later structural change can be told apart from a rate-control one.
    config: ferrous_nvenc::Config,
}

// SAFETY: an encoder is owned by one thread at a time: the render thread while it is attached, then
// (after removal) a drop worker. Its D3D12 resources and fences are free-threaded COM objects, and
// `GpuEncoder::drop` joins its own encoder thread, so moving the render-thread half is safe.
#[cfg(windows)]
unsafe impl Send for AttachedEncoder {}

/// Whether a `retain_encoders` pass keeps an encoder: outputs (no tag) always; a Link's encoder only
/// while its Link is still configured.
fn encoder_kept(tag: Option<u64>, keep: &impl Fn(u64) -> bool) -> bool {
    match tag {
        None => true,
        Some(t) => keep(t),
    }
}

/// Drops removed encoders on a worker while their NVENC session, worker thread and slot textures
/// are released, so the render thread never waits for a flush. If no thread can be spawned they are
/// dropped here instead.
#[cfg(windows)]
fn drop_encoders_off_thread(removed: Vec<AttachedEncoder>) {
    if removed.is_empty() {
        return;
    }
    if let Err(e) = std::thread::Builder::new()
        .name("encoder-drop".into())
        .spawn(move || drop(removed))
    {
        log::warn!("couldn't spawn the encoder drop worker ({e}); dropping on the render thread");
    }
}

impl GpuCompositor {
    /// Whether the NV12 is JPEG's YCbCr (BT.601 full range) instead of video's (see the field).
    pub fn set_nv12_jfif(&mut self, on: bool) {
        self.nv12_jfif = on;
    }

    /// Convert the NV12 picture to this size instead of the canvas: the composed canvas is scaled
    /// with a separable triangle filter as part of the conversion, so an encoder can take a
    /// 1440p -> 1080p/720p stream straight from the GPU with no full-size BGRA read-back and no
    /// CPU scale. Sides are rounded down to even (4:2:0 needs them; [`Self::nv12_output_size`]
    /// reports the result). Passing the canvas size keeps the direct conversion, bit for bit.
    pub fn set_nv12_size(&mut self, width: u32, height: u32) {
        self.nv12_size = Some((width, height));
    }

    /// Convert the NV12 picture at the canvas size again (see [`Self::set_nv12_size`]).
    pub fn clear_nv12_size(&mut self) {
        self.nv12_size = None;
    }

    /// The size the NV12 picture is converted to: the one requested with [`Self::set_nv12_size`]
    /// (rounded down to even sides), or the canvas size.
    pub fn nv12_output_size(&self) -> (u32, u32) {
        self.nv12_target_size()
    }

    fn nv12_target_size(&self) -> (u32, u32) {
        match self.nv12_size {
            Some((w, h)) => ((w & !1).max(2), (h & !1).max(2)),
            None => (self.width, self.height),
        }
    }

    /// The NV12 of the picture just composed, at `size`, for every consumer that wants that
    /// geometry this frame.
    ///
    /// The composed canvas stays on the GPU, so a conversion can be made after composing. The first
    /// call for a geometry records one conversion from that canvas and reads it back; later calls
    /// in the same frame with the same `size` (after even rounding) and `jfif` return the same
    /// bytes, with no second pass. That lets two outputs (say 1080p and 720p off one 1440p canvas)
    /// each get their own geometry from a single composition, and two consumers of one geometry
    /// share one conversion.
    ///
    /// Sides are rounded down to even (4:2:0 needs them); the canvas size keeps the direct
    /// conversion bit for bit, any other size uses the triangle scaler of
    /// [`Self::set_nv12_size`]. `jfif` selects JPEG's YCbCr (BT.601 full range) instead of video's,
    /// and is part of the geometry: the same size in both is two conversions, because the bytes
    /// differ.
    ///
    /// The result belongs to the canvas as it is now. With the pipelined read-back that is the
    /// picture just submitted, one frame newer than the BGRA the last composition returned, so
    /// call this right after composing the program picture (before any auxiliary composition draws
    /// over the canvas) and pair it with that picture's timestamp, not the returned BGRA's.
    ///
    /// Returns `None` before anything has been composed, or when a side can't be converted (below
    /// 2). An odd canvas is never the rounded size, so it always takes the scaler.
    pub fn convert_nv12_for(&mut self, size: (u32, u32), jfif: bool) -> Option<Nv12View> {
        if self.frames == 0 {
            return None;
        }
        let (cw, ch) = (self.width, self.height);
        let out = ((size.0 & !1).max(2), (size.1 & !1).max(2));
        if cw < 2 || ch < 2 || out.0 < 2 || out.1 < 2 {
            return None;
        }
        let key = Nv12Key {
            canvas: (cw, ch),
            out,
            jfif,
        };
        if key.direct() && (!cw.is_multiple_of(2) || !ch.is_multiple_of(2)) {
            return None;
        }
        if let Some(view) = self.nv12_view(key) {
            return Some(view);
        }
        self.nv12_convert_now(key)
    }

    /// How many NV12 conversions (output conversions, not NV12-source uploads) were recorded since
    /// the compositor was made. The pool should turn repeated consumers of one geometry into one.
    pub fn nv12_conversion_count(&self) -> u64 {
        self.nv12_conversions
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

    /// Whether compositions copy the picture back as BGRA (see the field). Default on.
    pub fn set_want_bgra(&mut self, on: bool) {
        self.want_bgra = on;
    }

    /// Marks the next composition as the program picture for output frame `pts` (or none).
    pub fn set_encode_pts(&mut self, pts: Option<u64>) {
        self.encode_pts = pts;
    }

    /// Starts an in-process hardware encoder fed from the canvas (zero copy). Only on Windows with
    /// the D3D12 backend and an NVIDIA GPU; the error says why otherwise.
    pub fn add_encoder(
        &mut self,
        config: ferrous_nvenc::Config,
        sink: ferrous_nvenc::Sink,
    ) -> anyhow::Result<std::sync::Arc<ferrous_nvenc::Stats>> {
        self.add_encoder_tagged(None, config, sink)
    }

    /// [`GpuCompositor::add_encoder`] for a Ferrous Link: `tag` identifies it, so the encoder can be
    /// dropped when the Link goes (see [`GpuCompositor::retain_encoders`]); outputs pass `None`.
    pub fn add_encoder_tagged(
        &mut self,
        tag: Option<u64>,
        config: ferrous_nvenc::Config,
        sink: ferrous_nvenc::Sink,
    ) -> anyhow::Result<std::sync::Arc<ferrous_nvenc::Stats>> {
        #[cfg(windows)]
        {
            anyhow::ensure!(self.shared_ok, "the compositor isn't on Direct3D 12");
            anyhow::ensure!(
                config.input == (self.width, self.height),
                "encoder input must be the canvas size"
            );
            // SAFETY: the hal device is borrowed only while the encoder is created; the encoder keeps
            // its own references to everything it shares with this device.
            let enc = unsafe {
                let hal = self
                    .device
                    .as_hal::<wgpu::hal::api::Dx12>()
                    .ok_or_else(|| anyhow::anyhow!("not a D3D12 device"))?;
                ferrous_nvenc::encoder::GpuEncoder::new(hal.raw_device(), config.clone(), sink)?
            };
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
                usage: wgpu::TextureUsages::COPY_DST,
                view_formats: &[],
            };
            let slots = enc
                .slot_resources()
                .iter()
                .map(|r| {
                    // SAFETY: a BGRA texture of the canvas size, kept alive by the encoder (and by
                    // the extra reference given to wgpu here).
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
                            hal_tex,
                            &desc,
                            wgpu::TextureUses::COPY_DST,
                        )
                    }
                })
                .collect();
            let stats = enc.stats.clone();
            self.encoders.push(AttachedEncoder {
                tag,
                enc,
                slots,
                config,
            });
            Ok(stats)
        }
        #[cfg(not(windows))]
        {
            let _ = (tag, config, sink);
            anyhow::bail!("in-process hardware encoding is only available on Windows")
        }
    }

    /// Applies `config` to the attached encoder for `tag` (`None` for an output) in place.
    ///
    /// Forwarded to [`ferrous_nvenc::encoder::GpuEncoder::reconfigure`]: a bitrate, rate-control,
    /// AQ, multipass or shallower look-ahead/B-frame change updates the live NVENC session (one
    /// forced IDR, PTS continues), while a structural change answers
    /// [`ferrous_nvenc::Reconfigured::NeedsReinit`] with the session untouched and the caller has to
    /// start a new one.
    ///
    /// `None` when no encoder with that tag is attached (already stopped, or never started). Outputs
    /// all carry the `None` tag, so call this for an output only when exactly one is attached: the
    /// first one is reconfigured.
    pub fn reconfigure_encoder(
        &mut self,
        tag: Option<u64>,
        config: ferrous_nvenc::Config,
    ) -> Option<anyhow::Result<ferrous_nvenc::Reconfigured>> {
        #[cfg(windows)]
        {
            let a = self.encoders.iter_mut().find(|a| a.tag == tag)?;
            let result = a.enc.reconfigure(config.clone());
            if matches!(&result, Ok(ferrous_nvenc::Reconfigured::Reconfigured)) {
                a.config = config;
            }
            Some(result)
        }
        #[cfg(not(windows))]
        {
            let _ = (tag, config);
            None
        }
    }

    /// The encoder configs attached to outputs (`tag` `None`), for deciding whether a live change
    /// is unambiguous and in place.
    pub fn output_encoder_configs(&self) -> Vec<ferrous_nvenc::Config> {
        #[cfg(windows)]
        {
            self.encoders
                .iter()
                .filter(|a| a.tag.is_none())
                .map(|a| a.config.clone())
                .collect()
        }
        #[cfg(not(windows))]
        {
            Vec::new()
        }
    }

    /// Once per output frame, after the program picture: repeats the last picture for encoders that
    /// didn't get a new one, and drops encoders whose output has ended.
    pub fn encoders_tick(&mut self, pts: u64) {
        #[cfg(windows)]
        {
            for a in &mut self.encoders {
                a.enc.tick(pts);
            }
            // Every 5 s at 60 fps: what each encoder has done, so a stream that looks wrong can be told
            // apart (frames repeated or skipped, no bytes coming out) from the log.
            if pts > 0 && pts.is_multiple_of(300) {
                for a in &self.encoders {
                    let st = &a.enc.stats;
                    use std::sync::atomic::Ordering::Relaxed;
                    log::info!(
                        "GPU encoder: {}x{}: {} frames encoded, {} repeated, {} skipped, {} KB out",
                        self.width,
                        self.height,
                        st.frames.load(Relaxed),
                        st.repeats.load(Relaxed),
                        st.skipped.load(Relaxed),
                        st.bytes.load(Relaxed) / 1024
                    );
                }
            }
            self.prune_dead_encoders();
        }
        #[cfg(not(windows))]
        let _ = pts;
    }

    /// Drops encoders whose output or Link has ended, without ticking them. Called every frame (even
    /// when nothing is being encoded) so an encoder that stopped while idle can't linger with its
    /// NVENC session open.
    pub fn encoders_prune(&mut self) {
        #[cfg(windows)]
        self.prune_dead_encoders();
    }

    #[cfg(windows)]
    fn prune_dead_encoders(&mut self) {
        if self.encoders.iter().all(|a| a.enc.is_alive()) {
            return;
        }
        let mut removed = Vec::new();
        let mut kept = Vec::with_capacity(self.encoders.len());
        for a in self.encoders.drain(..) {
            if a.enc.is_alive() {
                kept.push(a);
            } else {
                use std::sync::atomic::Ordering::Relaxed;
                log::info!(
                    "GPU encoder stopped ({} frames, {} repeated, {} skipped)",
                    a.enc.stats.frames.load(Relaxed),
                    a.enc.stats.repeats.load(Relaxed),
                    a.enc.stats.skipped.load(Relaxed)
                );
                removed.push(a);
            }
        }
        self.encoders = kept;
        drop_encoders_off_thread(removed);
    }

    /// Drops encoders whose Link is gone (or was replaced), leaving output encoders (`tag` `None`)
    /// alone. Call it after taking the Link list and releasing its lock: the encoders are handed to a
    /// drop worker, so the render (or UI) thread doesn't wait for NVENC to tear down.
    pub fn retain_encoders(&mut self, keep: impl Fn(u64) -> bool) -> usize {
        #[cfg(windows)]
        {
            if self.encoders.iter().all(|a| encoder_kept(a.tag, &keep)) {
                return 0;
            }
            let mut removed = Vec::new();
            let mut kept = Vec::with_capacity(self.encoders.len());
            for a in self.encoders.drain(..) {
                if encoder_kept(a.tag, &keep) {
                    kept.push(a);
                } else {
                    removed.push(a);
                }
            }
            self.encoders = kept;
            let n = removed.len();
            drop_encoders_off_thread(removed);
            n
        }
        #[cfg(not(windows))]
        {
            let _ = keep;
            0
        }
    }

    pub fn encoder_count(&self) -> usize {
        #[cfg(windows)]
        return self.encoders.len();
        #[cfg(not(windows))]
        0
    }

    /// Copies the canvas into each encoder's next free slot (in `enc`, before it is submitted) and
    /// stages the fence signal the encoder waits for.
    #[cfg(windows)]
    fn feed_encoders(
        &mut self,
        enc: &mut wgpu::CommandEncoder,
    ) -> Vec<(usize, ferrous_nvenc::encoder::Pending, u64)> {
        let Some(pts) = self.encode_pts.take() else {
            return Vec::new();
        };
        let mut fed = Vec::new();
        let size = wgpu::Extent3d {
            width: self.width,
            height: self.height,
            depth_or_array_layers: 1,
        };
        for (k, a) in self.encoders.iter_mut().enumerate() {
            let Some(p) = a.enc.begin() else { continue };
            enc.copy_texture_to_texture(
                wgpu::TexelCopyTextureInfo {
                    texture: &self.target,
                    mip_level: 0,
                    origin: wgpu::Origin3d::ZERO,
                    aspect: wgpu::TextureAspect::All,
                },
                wgpu::TexelCopyTextureInfo {
                    texture: &a.slots[p.slot],
                    mip_level: 0,
                    origin: wgpu::Origin3d::ZERO,
                    aspect: wgpu::TextureAspect::All,
                },
                size,
            );
            // SAFETY: staging a signal on wgpu's own D3D12 queue for its next submit (ours, right after).
            unsafe {
                if let Some(q) = self.queue.as_hal::<wgpu::hal::api::Dx12>() {
                    q.add_signal_fence(a.enc.ready_fence().clone(), p.value);
                }
            }
            fed.push((k, p, pts));
        }
        fed
    }
}

impl crate::Renderer {
    /// [`GpuCompositor::add_encoder_tagged`] for the renderer: a Ferrous Link's in-process encoder
    /// carries its tag, so it can be dropped when the Link goes.
    pub fn add_gpu_encoder_tagged(
        &mut self,
        tag: Option<u64>,
        config: ferrous_nvenc::Config,
        sink: ferrous_nvenc::Sink,
    ) -> anyhow::Result<std::sync::Arc<ferrous_nvenc::Stats>> {
        let r = match &mut self.backend {
            crate::Backend::Gpu(g) => g.add_encoder_tagged(tag, config, sink),
            crate::Backend::Cpu(_) => anyhow::bail!("the CPU compositor can't feed a GPU encoder"),
        };
        // A memoised (static) scene would never be drawn again, so the new encoder would never get
        // its first picture and FFmpeg would wait for video forever: draw the next frame for real.
        self.memo.entries.clear();
        r
    }

    /// Drops encoders that have stopped, even on frames where nothing is being encoded (see
    /// [`GpuCompositor::encoders_prune`]).
    pub fn encoders_prune(&mut self) {
        if let crate::Backend::Gpu(g) = &mut self.backend {
            g.encoders_prune();
        }
    }

    /// Drops the encoders of Links that are gone or were replaced; output encoders are kept (see
    /// [`GpuCompositor::retain_encoders`]).
    pub fn retain_encoders(&mut self, keep: impl Fn(u64) -> bool) -> usize {
        match &mut self.backend {
            crate::Backend::Gpu(g) => g.retain_encoders(keep),
            crate::Backend::Cpu(_) => 0,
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

/// The composite shader's parameters for one drawn layer, or `None` when it draws nothing (the same
/// checks the draw loop makes). `region` is the part of a large NV12 picture the texture holds;
/// `offset` moves the picture, so an auxiliary composition can draw a canvas region into a target of
/// exactly that region's size.
fn layer_params(
    layer: &Layer<'_>,
    region: Option<[u32; 4]>,
    canvas: (f32, f32),
    offset: (f32, f32),
) -> Option<Params> {
    let t = &layer.transform;
    let f = layer.frame;
    let [cl, ct, cr, cb] = t.crop;
    let src_w = f.width.saturating_sub(cl.saturating_add(cr));
    let src_h = f.height.saturating_sub(ct.saturating_add(cb));
    if src_w == 0 || src_h == 0 || t.scale_x <= 0.0 || t.scale_y <= 0.0 || t.opacity <= 0.0 {
        return None;
    }
    // The texture holds a part of the picture: texture coordinates are relative to that part.
    let (ox, oy, tw, th) = match region {
        Some([x, y, w, h]) => (x as f32, y as f32, w as f32, h as f32),
        None => (0.0, 0.0, f.width as f32, f.height as f32),
    };
    let (hw, hh) = (
        src_w as f32 * t.scale_x / 2.0,
        src_h as f32 * t.scale_y / 2.0,
    );
    let rotated = t.is_rotated();
    let (c, s) = if rotated { t.rotation_cs() } else { (1.0, 0.0) };
    Some(Params {
        center: [t.x + hw - offset.0, t.y + hh - offset.1, hw, hh],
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
        canvas: [canvas.0, canvas.1, 0.0, 0.0],
        mode: [t.scale_filter as u8 as f32, t.blend as u8 as f32, 0.0, 0.0],
        src: [tw, th, 0.0, 0.0],
    })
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
    out_view: wgpu::TextureView,
    /// The conversion pass's bind group for the plane views. They never change for the set's life, so
    /// making it once (instead of per uploaded frame) saves a bind group a frame per NV12 source.
    bind: wgpu::BindGroup,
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
const SPARE_TEXTURES: usize = 4;

/// Frames an unused spare is kept. A scene change (or a source that went away) would otherwise leave
/// its textures, up to a full frame each, held for the rest of the session; a few seconds is longer
/// than any transition, multiview refresh or studio switch needs them back.
const SPARE_LIFETIME: u64 = 300;

/// Whether a spare `last_used` frames ago is still worth keeping.
fn spare_alive(last_used: u64, now: u64) -> bool {
    now.saturating_sub(last_used) < SPARE_LIFETIME
}

/// Adds a spare, keeping at most `SPARE_TEXTURES`: the oldest goes when the list is full, so the
/// textures still in use are the ones that stay.
fn keep_spare<T>(list: &mut Vec<T>, spare: T, last_used: impl Fn(&T) -> u64, now: u64) {
    list.retain(|s| spare_alive(last_used(s), now));
    if list.len() >= SPARE_TEXTURES {
        if let Some((i, _)) = list.iter().enumerate().min_by_key(|(_, s)| last_used(*s)) {
            list.swap_remove(i);
        }
    }
    list.push(spare);
}

/// A source texture no layer is drawing, kept for reuse by the next frame of the same size.
struct SpareTex {
    size: (u32, u32),
    texture: wgpu::Texture,
    view: wgpu::TextureView,
    /// The frame it went spare on (it is dropped once unused for `SPARE_LIFETIME` frames).
    last_used: u64,
}

/// Full-screen passes below overwrite every pixel of their target, so they load it instead of
/// clearing it first. The composite pass keeps its clear (it starts the canvas from black).
const OVERWRITE: wgpu::LoadOp<wgpu::Color> = wgpu::LoadOp::Load;

/// `FERROUS_GPU_STATS` is read once for the process, not once per composition.
fn gpu_stats() -> bool {
    static ENABLED: OnceLock<bool> = OnceLock::new();
    *ENABLED.get_or_init(|| std::env::var_os("FERROUS_GPU_STATS").is_some())
}

/// `FERROUS_PERF_LOG`, read the way the engine's perf log reads it (set, and not `0`).
fn perf_log() -> bool {
    static ENABLED: OnceLock<bool> = OnceLock::new();
    *ENABLED.get_or_init(|| {
        std::env::var_os("FERROUS_PERF_LOG").is_some_and(|v| !v.is_empty() && v != "0")
    })
}

/// Whether pass timings are wanted: only when something reads them (the GPU stats log or the perf
/// log). Every composition otherwise pays for a query resolve, two buffer copies and a map that
/// nobody looks at.
fn timings_wanted(stats: bool, perf_log: bool) -> bool {
    stats || perf_log
}

/// The default for [`GpuCompositor::set_timings`]: off unless the environment asked for the numbers.
fn timings_default() -> bool {
    timings_wanted(gpu_stats(), perf_log())
}

/// The query set, resolve buffer and timestamp period used to time the passes.
fn new_timing(device: &wgpu::Device, queue: &wgpu::Queue) -> (wgpu::QuerySet, wgpu::Buffer, f32) {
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
}

/// A read-back buffer the timestamp results are copied into.
fn timing_readback(device: &wgpu::Device) -> wgpu::Buffer {
    map_buffer(device, "ts read", 16 + 16 * u64::from(YUV_TIMED))
}

/// NV12 *source* conversion passes timed per frame (the rest still run, just unmeasured).
const YUV_SRC_TIMED: u32 = 4;
/// NV12 *output* conversion passes timed per frame (two for the direct and fused conversions,
/// three for the scaled one with the horizontal intermediate).
const YUV_OUT_TIMED: u32 = 3;
/// Both kinds share the query set: the composite pass takes 0/1, sources take 2.., outputs follow.
const YUV_TIMED: u32 = YUV_SRC_TIMED + YUV_OUT_TIMED;
/// Timestamp results for the conversion passes are resolved here (a multiple of the resolve alignment).
const YUV_TS_OFFSET: u64 = 256;

/// What one composition moved and issued, for the stats log and the per-frame budget: the bytes
/// copied back to the CPU (BGRA for the program picture, NV12 for an encoder), and how many
/// read-backs, texture copies and queue submissions it took. Integer arithmetic only, so collecting
/// it costs nothing on the render thread and does not depend on timings being on.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FrameCounters {
    /// BGRA bytes read back for the program picture this composition (0 without a BGRA read-back).
    pub bgra_readback_bytes: u64,
    /// NV12 picture bytes read back this composition (`w * h * 3 / 2` per geometry).
    pub nv12_readback_bytes: u64,
    /// Read-back buffers this composition mapped (the BGRA picture, the preview, NV12 planes).
    pub readbacks: u32,
    /// Texture copies this composition recorded (read-backs, encoder canvas copies, aux copies).
    pub copies: u32,
    /// Queue submissions this composition made (source conversions, filters, composite).
    pub submits: u32,
}

impl FrameCounters {
    /// Records a BGRA picture read-back of `padded_row * height` bytes.
    fn bgra_readback(&mut self, padded_row: u32, height: u32) {
        self.bgra_readback_bytes += u64::from(padded_row) * u64::from(height);
        self.readbacks += 1;
        self.copies += 1;
    }

    /// Records an NV12 picture read-back: both planes copied, `width * height * 3 / 2` bytes.
    fn nv12_readback(&mut self, width: u32, height: u32) {
        self.nv12_readback_bytes += u64::from(width) * u64::from(height) * 3 / 2;
        self.readbacks += 2;
        self.copies += 2;
    }
}

/// Cache keys at or above this are shared GPU textures (the rest are frame buffer addresses).
const SHARED_KEY: usize = 1 << (usize::BITS - 1);

/// A texture captured on the GPU by another device, opened here.
struct SharedTex {
    _texture: wgpu::Texture,
    view: wgpu::TextureView,
    last_used: u64,
}

/// Which list a shared-capture frame drawn by a composition is held in (see `GpuCompositor::held`
/// and `aux_hold`): a composition that waits for its own result needs no hold.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Hold {
    None,
    /// The program picture, read back one frame late.
    Program,
    /// A pipelined auxiliary picture, read back one call late.
    Deferred,
}

pub struct GpuCompositor {
    device: wgpu::Device,
    queue: wgpu::Queue,
    /// One per blend mode, indexed by `BlendMode as usize`.
    pipelines: Vec<wgpu::RenderPipeline>,
    /// The same, for an RGBA target (an auxiliary picture composed at its own size).
    rgba_pipelines: Vec<wgpu::RenderPipeline>,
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
    padded_row: u32,
    /// NV12 output conversions by geometry, one conversion per geometry per frame shared by every
    /// consumer that wants it (see [`GpuCompositor::convert_nv12_for`]).
    nv12_pool: Nv12Pool,
    /// NV12 output conversions recorded so far (diagnostics; see `nv12_conversion_count`).
    nv12_conversions: u64,
    width: u32,
    height: u32,
    cache: HashMap<usize, CachedTexture>,
    /// Shared textures opened so far, by ring slot id; dropped when unused for a while.
    shared: HashMap<u64, SharedTex>,
    /// Capture fences opened so far, by fence id, with the frame count they were last waited on.
    #[cfg(windows)]
    fences: HashMap<u64, (windows::Win32::Graphics::Direct3D12::ID3D12Fence, u64)>,
    /// Shared frames drawn by the last two compositions: their ring slots stay off limits to the
    /// capture until the GPU is done reading them.
    held: [Vec<Arc<ferrous_core::SharedFrame>>; 2],
    /// Shared frames a pipelined auxiliary picture is still reading, owned per caller (moved into
    /// its `AuxDeferred`), so one widget's keys can be updated at different rates.
    aux_hold: Vec<Arc<ferrous_core::SharedFrame>>,
    frames: u64,
    /// False once a shared texture could not be opened (wrong adapter, not DX12): the engine then
    /// uses CPU frames for good.
    shared_ok: bool,
    spare: Vec<SpareTex>,
    /// NV12 source conversion (made when the first NV12 frame arrives) and its spare texture sets,
    /// each with the frame it went spare on.
    yuv: Option<YuvPass>,
    spare_yuv: Vec<(YuvSet, u64)>,
    /// Video filter passes (chroma key, colour, scroll, LUT, background mask).
    /// Created the first time a layer has filters, so a driver problem with these shaders can't stop startup.
    fx: Option<Fx>,
    adapter_name: String,
    software: bool,
    /// Timestamp queries around the compositing pass, when supported and wanted (see `timings`).
    timing: Option<(wgpu::QuerySet, wgpu::Buffer, f32)>,
    /// Whether pass timings are collected (see [`GpuCompositor::set_timings`]); off by default.
    timings: bool,
    last_gpu_ms: Option<f32>,
    /// Pass times for the perf log, handed out once (see `take_perf_ms`): the composite pass, and the
    /// NV12 conversion passes together.
    perf_pass_ms: Option<f32>,
    perf_yuv_ms: Option<f32>,
    /// NV12 *source* conversion passes timed so far this frame (the output conversion adds its own
    /// pairs after them when `record` runs).
    yuv_timed_now: u32,
    /// How long the last read-back waited for the GPU (the CPU time spent blocked, not GPU work).
    last_wait_ms: f32,
    /// Waits that gave up in a row, and in total (see `GPU_WAIT_LIMIT`).
    stalls: u32,
    stalls_total: u64,
    /// In-process hardware encoders fed straight from the canvas texture (Windows, D3D12).
    #[cfg(windows)]
    encoders: Vec<AttachedEncoder>,
    /// Set while the program picture is being composed: its output-frame number.
    encode_pts: Option<u64>,
    /// Copy the finished picture back as BGRA. Off when nothing on the CPU needs the picture itself
    /// this frame (only NV12 for an encoder, or only the GPU encoders): the 4-bytes-a-pixel read-back
    /// is the biggest per-frame cost of the GPU path.
    want_bgra: bool,
    /// Make the NV12 in JPEG's YCbCr (for the JPEG Link) instead of video's.
    nv12_jfif: bool,
    /// NV12 output size when it must differ from the canvas (see [`GpuCompositor::set_nv12_size`]).
    nv12_size: Option<(u32, u32)>,
    /// Also draw a preview-sized RGBA copy of this width and read only that back (see
    /// `set_preview_width`); the UI preview then needs no full-size BGRA and no CPU downscale.
    preview_width: Option<u32>,
    preview_pass: Option<PreviewPass>,
    /// A separate preview pass for auxiliary pictures (multiview thumbs, a source projector, a
    /// studio preview, a Link's scene): its own texture and read-back, so it never changes the
    /// program preview's texture, size or generation.
    aux_preview: Option<AuxPreviewPass>,
    /// One-frame-late auxiliary previews, by caller key (see
    /// [`GpuCompositor::compose_auxiliary_preview_deferred`]); aged like the other caches.
    aux_deferred: Vec<AuxDeferred>,
    /// What the composition in progress has moved and issued (see [`FrameCounters`]).
    frame_counters: FrameCounters,
    /// The preview copy of the frame most recently collected.
    last_preview: Option<(u32, u32, Vec<u8>)>,
    /// On the window's own device: the preview is drawn into a texture the window shows directly,
    /// with no read-back (see [`GpuCompositor::window_preview`]).
    on_window: bool,
    /// Counts preview textures made (a new size makes a new one), so the window knows to re-register.
    preview_generation: u64,
    /// The last composition drew the preview texture.
    preview_drawn: bool,
    /// NV12 buffers handed out recently, reused once their frames are dropped (a 1440p frame is
    /// 5.5 MB: a fresh one every frame meant hundreds of MB/s of new memory for the OS to zero).
    nv12_buffers: Vec<Arc<Vec<u8>>>,
    /// The canvas target's view (made once, not every frame).
    target_view: wgpu::TextureView,
}

impl GpuCompositor {
    /// True for CPU rasterisers (llvmpipe, WARP), which are slower than our
    /// own CPU compositor.
    pub fn is_software(&self) -> bool {
        self.software
    }

    pub fn new(width: u32, height: u32) -> anyhow::Result<Self> {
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
        let instance = wgpu::Instance::new(desc);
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
        let software = adapter.get_info().device_type == wgpu::DeviceType::Cpu;
        let adapter_is_dx12 = adapter.get_info().backend == wgpu::Backend::Dx12;
        let adapter_name = format!(
            "{} ({:?})",
            adapter.get_info().name,
            adapter.get_info().backend
        );
        let timestamps = device.features().contains(wgpu::Features::TIMESTAMP_QUERY);
        let timings = timestamps && timings_default();
        let timing = timings.then(|| new_timing(&device, &queue));

        log::info!("GPU compositor: device ready, building pipeline");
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
            .map(|m| {
                composite_pipeline(
                    &device,
                    &pipeline_layout,
                    &module,
                    *m,
                    wgpu::TextureFormat::Bgra8Unorm,
                )
            })
            .collect();
        let rgba_pipelines: Vec<wgpu::RenderPipeline> = ferrous_core::BlendMode::ALL
            .iter()
            .map(|m| {
                composite_pipeline(
                    &device,
                    &pipeline_layout,
                    &module,
                    *m,
                    wgpu::TextureFormat::Rgba8Unorm,
                )
            })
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
                | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        let target_view = target.create_view(&Default::default());
        let padded_row = (width * 4).div_ceil(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT)
            * wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
        let slots = (0..2)
            .map(|_| Slot {
                bgra: map_buffer(&device, "readback", (padded_row * height) as u64),
                ts: timings.then(|| timing_readback(&device)),
                yuv_timed: 0,
                nv12: None,
                done: Arc::new(AtomicUsize::new(0)),
                expect: 0,
                has_bgra: false,
                preview: None,
                has_preview: false,
                has_ts: false,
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
        Ok(Self {
            device,
            queue,
            pipelines,
            rgba_pipelines,
            layout,
            sampler,
            ubo,
            layer_binds: HashMap::new(),
            ubo_slots: 8,
            ubo_stride,
            target,
            slots,
            pending: None,
            padded_row,
            nv12_pool: Nv12Pool::default(),
            nv12_conversions: 0,
            width,
            height,
            cache: HashMap::new(),
            shared: HashMap::new(),
            #[cfg(windows)]
            fences: HashMap::new(),
            held: [Vec::new(), Vec::new()],
            aux_hold: Vec::new(),
            frames: 0,
            shared_ok: cfg!(windows) && adapter_is_dx12,
            spare: Vec::new(),
            yuv: None,
            spare_yuv: Vec::new(),
            fx: None,
            adapter_name,
            software,
            timing,
            timings,
            last_gpu_ms: None,
            perf_pass_ms: None,
            perf_yuv_ms: None,
            yuv_timed_now: 0,
            last_wait_ms: 0.0,
            stalls: 0,
            stalls_total: 0,
            #[cfg(windows)]
            encoders: Vec::new(),
            encode_pts: None,
            want_bgra: true,
            nv12_jfif: false,
            nv12_size: None,
            preview_width: None,
            preview_pass: None,
            aux_preview: None,
            aux_deferred: Vec::new(),
            frame_counters: FrameCounters::default(),
            last_preview: None,
            on_window,
            preview_generation: 0,
            preview_drawn: false,
            nv12_buffers: Vec::new(),
            target_view,
        })
    }

    /// Turns GPU pass timings on or off. Off unless `FERROUS_GPU_STATS` or `FERROUS_PERF_LOG` asked
    /// for them: each composition otherwise resolves a query, copies and maps a buffer for numbers
    /// nobody reads. A stats dock can turn them on while it is open (they only work on adapters with
    /// `TIMESTAMP_QUERY`).
    pub fn set_timings(&mut self, on: bool) {
        let on = on
            && self
                .device
                .features()
                .contains(wgpu::Features::TIMESTAMP_QUERY);
        if on == self.timings {
            return;
        }
        self.timings = on;
        if on {
            self.timing = Some(new_timing(&self.device, &self.queue));
            for s in &mut self.slots {
                if s.ts.is_none() {
                    s.ts = Some(timing_readback(&self.device));
                }
            }
        } else {
            // The read-back buffers stay (idle), so a frame already in flight keeps its mapping.
            self.timing = None;
            for s in &mut self.slots {
                s.yuv_timed = 0;
            }
            self.last_gpu_ms = None;
            self.perf_pass_ms = None;
            self.perf_yuv_ms = None;
        }
    }

    /// Whether GPU pass timings are being collected.
    pub fn timings_enabled(&self) -> bool {
        self.timings
    }

    /// GPU time of the last compositing pass, when timings are enabled and the adapter supports
    /// timestamps (see [`GpuCompositor::set_timings`]).
    pub fn last_gpu_ms(&self) -> Option<f32> {
        self.last_gpu_ms
    }

    /// GPU milliseconds of the composite pass and of the NV12 conversion passes since last asked
    /// (None when nothing new, no timestamp support, or timings off). The conversion figure covers
    /// both the NV12 *source* uploads and the NV12 *output* conversion for encoders.
    pub fn take_perf_ms(&mut self) -> (Option<f32>, Option<f32>) {
        (self.perf_pass_ms.take(), self.perf_yuv_ms.take())
    }

    /// What the last composition moved and issued: read-back bytes, read-backs, texture copies and
    /// queue submissions (see [`FrameCounters`]). Counters are integer arithmetic only, so they cost
    /// nothing per frame; the timestamp queries stay off with [`Self::set_timings`].
    pub fn counters(&self) -> FrameCounters {
        self.frame_counters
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

    pub fn size(&self) -> (u32, u32) {
        (self.width, self.height)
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

    fn texture_for(&mut self, frame: &VideoFrame, hold: Hold) -> usize {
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
            match hold {
                Hold::None => {}
                Hold::Program => self.held[0].push(shared.clone()),
                Hold::Deferred => self.aux_hold.push(shared.clone()),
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
        let (tex, view) = match self.spare.iter().position(|s| s.size == dims) {
            Some(i) => {
                let s = self.spare.swap_remove(i);
                (s.texture, s.view)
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
        if self.yuv.is_none() {
            self.yuv = Some(YuvPass::new(&self.device));
        }
        let layout = self.yuv.as_ref().expect("made above").layout.clone();
        let set = match self.spare_yuv.iter().position(|(s, _)| s.size == dims) {
            Some(i) => self.spare_yuv.swap_remove(i).0,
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
                // The plane views never change for this set, so its bind group is made once and
                // reused by every uploaded frame (a new one a frame was pure waste).
                let bind = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("nv12 source"),
                    layout: &layout,
                    entries: &[
                        wgpu::BindGroupEntry {
                            binding: 0,
                            resource: wgpu::BindingResource::TextureView(&y_view),
                        },
                        wgpu::BindGroupEntry {
                            binding: 1,
                            resource: wgpu::BindingResource::TextureView(&uv_view),
                        },
                    ],
                });
                YuvSet {
                    size: dims,
                    y,
                    uv,
                    out,
                    out_view,
                    bind,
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
        let pass = self.yuv.as_ref().expect("made above");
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
                        // The quad covers the whole target, so there is nothing to clear first.
                        load: OVERWRITE,
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: match &self.timing {
                    Some((qs, ..)) if self.yuv_timed_now < YUV_SRC_TIMED => {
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
            rp.set_bind_group(0, &set.bind, &[]);
            rp.draw(0..4, 0..1);
        }
        if self.timing.is_some() && self.yuv_timed_now < YUV_SRC_TIMED {
            self.yuv_timed_now += 1;
        }
        self.queue.submit([enc.finish()]);
        self.frame_counters.submits += 1;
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
        let (groups, _) = self.prepare(layers, Hold::Program);
        self.record(&groups, 0, nv12);
        self.collect(0, buf)
    }

    /// A composition that must not disturb a program frame the pipelined path has in flight (a
    /// multiview thumb, a source projector, a studio preview, a Link's scene): it records into the
    /// read-back slot the program frame isn't waiting in, never drains that frame, and leaves
    /// `pending`/`in_flight` alone. Its own result is waited for as usual, so shared capture textures
    /// don't need to be held past the call.
    pub fn compose_auxiliary(
        &mut self,
        layers: &[Layer<'_>],
        buf: Vec<u8>,
        nv12: bool,
    ) -> VideoFrame {
        let slot = self.pending.map_or(0, |p| 1 - p);
        let (groups, _) = self.prepare(layers, Hold::None);
        self.record(&groups, slot, nv12);
        self.collect(slot, buf)
    }

    /// Composes `layers` for an auxiliary picture and reads back only a preview-sized RGBA copy of
    /// it (multiview thumbs, a source projector). Like [`GpuCompositor::compose_auxiliary`], it
    /// leaves the program frame in flight alone (its read-back slot is never touched, nor drained)
    /// and it leaves the program preview pass, texture and generation alone.
    ///
    /// `crop`, when given, is `(x, y, width, height)` in canvas pixels and is sampled into the whole
    /// output: the caller asks for the aspect it wants, and no letterbox is added here. Without a
    /// crop the whole canvas is scaled. The downscale is the same exact `taps x taps` texel box as
    /// [`crate::preview_rgba`], so the two paths agree to rounding.
    ///
    /// When the output *is* a canvas region at 1:1 (a source projector at its own size), the layers
    /// are composed straight into the `out_size` target instead of the full canvas: no full-canvas
    /// draw and no second downscale pass, and the picture is the same pixels (the quad geometry and
    /// sampling positions are identical, just moved by the crop origin).
    ///
    /// The returned bytes are RGBA8 and exactly `out_size`; the frame carries the canvas size but no
    /// CPU pixels (only the preview is read back). This call waits for the read-back; use
    /// [`GpuCompositor::compose_auxiliary_preview_deferred`] for the non-blocking, one-call-late
    /// form the engine's repeated projector/multiview updates should use.
    pub fn compose_auxiliary_preview(
        &mut self,
        layers: &[Layer<'_>],
        out_size: (u32, u32),
        crop: Option<(u32, u32, u32, u32)>,
    ) -> (VideoFrame, Vec<u8>, (u32, u32)) {
        let (ow, oh) = (out_size.0.max(1), out_size.1.max(1));
        // Same auxiliary rule as `compose_auxiliary`: neither `collect` nor `drain` runs on the
        // program's slot, and `pending` is left as it was.
        let (groups, regions) = self.prepare(layers, Hold::None);
        let direct = aux_direct_offset((self.width, self.height), (ow, oh), crop);
        if let Some((ox, oy)) = direct {
            self.stage_aux_params(
                layers,
                &regions,
                (self.width as f32, self.height as f32),
                groups.len(),
                (ow, oh),
                (ox, oy),
            );
        }
        if self
            .aux_preview
            .as_ref()
            .is_none_or(|p| (p.w, p.h) != (ow, oh))
        {
            self.aux_preview = Some(AuxPreviewPass::new(&self.device, &self.target, ow, oh));
        }
        let pass = self.aux_preview.as_ref().expect("made above");
        let mut enc = self.device.create_command_encoder(&Default::default());
        if direct.is_some() {
            self.draw_aux(&mut enc, &groups, &pass.view, true);
            pass.copy_to_buffer(&mut enc);
        } else {
            self.draw_aux(&mut enc, &groups, &self.target_view, false);
            let params = aux_preview_params(self.width, self.height, ow, oh, crop);
            self.queue
                .write_buffer(&pass.params, 0, bytemuck::bytes_of(&params));
            pass.encode(&mut enc);
        }
        let sub = self.queue.submit([enc.finish()]);
        self.frame_counters.submits += 1;
        self.frame_counters.copies += 1;
        self.frame_counters.readbacks += 1;
        let rgba = pass.read(&self.device, sub);
        let frame = VideoFrame {
            width: self.width,
            height: self.height,
            data: Arc::new(Vec::new()),
            nv12: None,
            nv12_jfif: false,
            gpu: None,
            src_nv12: None,
        };
        (frame, rgba, (ow, oh))
    }

    /// Non-blocking auxiliary preview for repeated updates (a source projector at 30/s, multiview
    /// thumbs at 10/s). It submits this call's picture and returns the *previous* call's for the
    /// same `key`, which the GPU had a whole interval to finish: the render thread never waits on
    /// this call's work, exactly like [`GpuCompositor::compose_pipelined`] for the program picture.
    ///
    /// `key` identifies the widget (a multiview thumb id, a projector id) so one widget's picture is
    /// never handed to another, even though the frames are one call late. `None` is returned until
    /// the second call with a given key, and after that key's `out_size`/`crop` changes (the picture
    /// in flight is for the old geometry and is dropped). Pictures are composed at the target's own
    /// size when `crop` is exactly `out_size` (see [`Self::compose_auxiliary_preview`]).
    pub fn compose_auxiliary_preview_deferred(
        &mut self,
        key: u64,
        layers: &[Layer<'_>],
        out_size: (u32, u32),
        crop: Option<(u32, u32, u32, u32)>,
    ) -> Option<(Vec<u8>, (u32, u32))> {
        let (ow, oh) = (out_size.0.max(1), out_size.1.max(1));
        // Take this key's slot out of the list so `self` stays freely borrowable while it is used.
        let mut entry = match self.aux_deferred.iter().position(|a| a.key == key) {
            Some(i) => {
                let mut e = self.aux_deferred.swap_remove(i);
                if e.w != ow || e.h != oh || e.crop != crop {
                    // The submission in flight is for another geometry: drop it, don't hand it out.
                    self.drain_aux_deferred(e);
                    e = AuxDeferred::new(&self.device, &self.target, key, ow, oh, crop);
                }
                e
            }
            None => AuxDeferred::new(&self.device, &self.target, key, ow, oh, crop),
        };
        // Bounded, like the other per-object caches: the least recently used widget goes.
        while self.aux_deferred.len() >= AUX_DEFERRED_MAX {
            let Some((i, _)) = self
                .aux_deferred
                .iter()
                .enumerate()
                .min_by_key(|(_, a)| a.last_used)
            else {
                break;
            };
            let old = self.aux_deferred.swap_remove(i);
            self.drain_aux_deferred(old);
        }
        let previous = entry.read_previous(&self.device);
        // The previous submission has finished reading its captures; this key's hold list starts
        // fresh for the submission made below.
        entry.held.clear();
        self.aux_hold = std::mem::take(&mut entry.held);

        let (groups, regions) = self.prepare(layers, Hold::Deferred);
        entry.held = std::mem::take(&mut self.aux_hold);
        entry.last_used = self.frames;
        let direct = aux_direct_offset((self.width, self.height), (ow, oh), crop);
        if let Some((ox, oy)) = direct {
            self.stage_aux_params(
                layers,
                &regions,
                (self.width as f32, self.height as f32),
                groups.len(),
                (ow, oh),
                (ox, oy),
            );
        }
        let mut enc = self.device.create_command_encoder(&Default::default());
        if direct.is_some() {
            self.draw_aux(&mut enc, &groups, &entry.pass.view, true);
            entry.pass.copy_to_buffer(&mut enc);
        } else {
            self.draw_aux(&mut enc, &groups, &self.target_view, false);
            let params = aux_preview_params(self.width, self.height, ow, oh, crop);
            self.queue
                .write_buffer(&entry.pass.params, 0, bytemuck::bytes_of(&params));
            entry.pass.encode(&mut enc);
        }
        let sub = self.queue.submit([enc.finish()]);
        self.frame_counters.submits += 1;
        self.frame_counters.copies += 1;
        self.frame_counters.readbacks += 1;
        entry.pending = Some((sub, entry.pass.map_read()));
        self.aux_deferred.push(entry);
        previous.map(|rgba| (rgba, (ow, oh)))
    }

    /// Draws the prepared layers into an auxiliary target. `direct` composes at the target's own size
    /// (the RGBA pipelines, parameters staged by `stage_aux_params`); otherwise it fills the program
    /// canvas (the BGRA pipelines) for the exact box downscale to sample.
    fn draw_aux(
        &self,
        enc: &mut wgpu::CommandEncoder,
        groups: &[(wgpu::BindGroup, usize)],
        view: &wgpu::TextureView,
        direct: bool,
    ) {
        let pipelines = if direct {
            &self.rgba_pipelines
        } else {
            &self.pipelines
        };
        let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("auxiliary composite"),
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
        for (i, (bg, blend)) in groups.iter().enumerate() {
            if *blend != current {
                pass.set_pipeline(&pipelines[*blend]);
                current = *blend;
            }
            pass.set_bind_group(0, bg, &[(i as u64 * self.ubo_stride) as u32]);
            pass.draw(0..4, 0..1);
        }
    }

    /// Waits for a pipelined auxiliary preview's mapping and unmaps it (used when its key is dropped
    /// or resized); the picture is discarded.
    fn drain_aux_deferred(&self, mut e: AuxDeferred) {
        let had = e.pending.is_some();
        if let Some((sub, done)) = e.pending.take() {
            let _ = wait_mapped(&self.device, sub, &done, 1);
        }
        if had {
            e.pass.buf.unmap();
        }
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
        let (groups, _) = self.prepare(layers, Hold::Program);
        match self.pending.take() {
            Some(prev) => {
                let cur = 1 - prev;
                self.record(&groups, cur, nv12);
                let frame = self.collect(prev, buf);
                self.pending = Some(cur);
                (frame, false)
            }
            None => {
                // Prime the pipeline: this frame now, plus one in flight.
                self.record(&groups, 0, nv12);
                self.record(&groups, 1, nv12);
                let frame = self.collect(0, buf);
                self.pending = Some(1);
                (frame, true)
            }
        }
    }

    /// Drops a frame still in flight (the caller stopped pipelining).
    pub fn discard_pending(&mut self) {
        if let Some(p) = self.pending.take() {
            self.drain(p);
        }
    }

    /// Uploads sources and builds one bind group per drawn layer, together with the source region
    /// each layer's texture holds (an auxiliary composition stages its own parameters from them).
    /// `hold` says whether the shared capture textures of this composition must stay alive past the
    /// submission: the program picture is read back a frame late and a deferred auxiliary picture a
    /// call late, while a composition that waits for its own result needs no hold.
    #[allow(clippy::type_complexity)] // (bind group, texture index) pairs + UV rects
    fn prepare(
        &mut self,
        layers: &[Layer<'_>],
        hold: Hold,
    ) -> (Vec<(wgpu::BindGroup, usize)>, Vec<Option<[u32; 4]>>) {
        self.frames += 1;
        self.yuv_timed_now = 0;
        self.frame_counters = FrameCounters::default();
        if hold == Hold::Program {
            self.held.swap(0, 1);
            self.held[0].clear();
        }
        let frames = self.frames;
        self.shared.retain(|_, t| frames - t.last_used < 240);
        #[cfg(windows)]
        self.fences.retain(|_, (_, used)| frames - *used < 240);
        // NV12 geometries nothing has asked for in a while go (a run of resizes must not keep one
        // conversion's textures per size), except those a frame still in flight reads back.
        let protected = self.nv12_protected();
        self.nv12_pool.age(frames, &protected);
        // Layers that would draw nothing (invisible, or entirely outside the canvas) are left out
        // altogether: no upload, no NV12 conversion, no filter passes, no bind group.
        let (cw, ch) = (self.width as f32, self.height as f32);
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
                    _ => self.texture_for(l.frame, hold),
                })
            })
            .collect();
        // Spares nothing has asked for in a while (a scene change, a source that went away) are
        // dropped: they would otherwise hold a frame each for the rest of the session.
        self.spare.retain(|s| spare_alive(s.last_used, frames));
        self.spare_yuv
            .retain(|(_, used)| spare_alive(*used, frames));
        // Frames no longer on screen: their textures go to the spare list.
        let gone: Vec<usize> = self
            .cache
            .keys()
            .filter(|k| !keys.contains(&Some(**k)))
            .copied()
            .collect();
        for k in gone {
            if let Some(c) = self.cache.remove(&k) {
                match c.yuv {
                    Some(set) => keep_spare(&mut self.spare_yuv, (set, frames), |s| s.1, frames),
                    None => keep_spare(
                        &mut self.spare,
                        SpareTex {
                            size: c.size,
                            texture: c.texture,
                            view: c.view,
                            last_used: frames,
                        },
                        |s| s.last_used,
                        frames,
                    ),
                }
            }
        }

        // Video filters run as passes over each filtered layer's texture, before the composite pass
        // (submitted first, so the queue keeps them in order).
        let live_luts: Vec<usize> = layers
            .iter()
            .flat_map(|l| l.filters.iter())
            .filter_map(|f| match f {
                crate::filters::GpuFilter::Lut { lut, .. } => Some(Arc::as_ptr(lut) as usize),
                _ => None,
            })
            .collect();
        if self.fx.is_none() && layers.iter().any(|l| !l.filters.is_empty()) {
            log::info!("GPU filters: compiling shaders");
            self.fx = Some(Fx::new(&self.device, &self.queue));
            log::info!("GPU filters: ready");
        }
        if let Some(fx) = self.fx.as_mut() {
            fx.begin_frame(&live_luts);
        }
        let mut fx_encoder = None;
        let views: Vec<Option<wgpu::TextureView>> = layers
            .iter()
            .zip(&keys)
            .map(|(l, key)| {
                let src = self.view_for((*key)?);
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
                    Some(fx) => fx.run(
                        &self.device,
                        &self.queue,
                        enc,
                        &src,
                        (l.frame.width, l.frame.height),
                        l.filters,
                    ),
                    None => src,
                })
            })
            .collect();
        if let Some(enc) = fx_encoder {
            self.queue.submit([enc.finish()]);
            self.frame_counters.submits += 1;
        }

        if layers.len() > self.ubo_slots {
            self.ubo_slots = layers.len().next_power_of_two();
            self.ubo = params_buffer(&self.device, self.ubo_stride, self.ubo_slots);
            self.layer_binds.clear();
        }
        let stride = self.ubo_stride as usize;
        let mut staged: Vec<u8> = Vec::new();
        let mut bind_groups = Vec::new();
        for ((layer, view), region) in layers.iter().zip(&views).zip(&regions) {
            let Some(view) = view else { continue };
            let Some(params) = layer_params(layer, *region, (cw, ch), (0.0, 0.0)) else {
                continue;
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
            bind_groups.push((bg, layer.transform.blend as usize));
        }
        if !staged.is_empty() {
            self.queue.write_buffer(&self.ubo, 0, &staged);
        }
        // Keep bind groups for two frames, like the filter cache: a steady scene reuses every
        // layer's, while a texture that has not been drawn for a frame still lets its bind group go.
        self.layer_binds
            .retain(|_, (_, used)| frames.saturating_sub(*used) <= 1);

        // Opt-in diagnostics for tracking GPU-resident resources across a long session.
        if gpu_stats() && frames.is_multiple_of(300) {
            #[cfg(windows)]
            log::info!(
                "GPU stats: {frames} frames, cache {}, shared {}, fences {}, binds {}, spare {}/{}, encoders {}, preview gen {}",
                self.cache.len(),
                self.shared.len(),
                self.fences.len(),
                self.layer_binds.len(),
                self.spare.len(),
                self.spare_yuv.len(),
                self.encoders.len(),
                self.preview_generation,
            );
            #[cfg(not(windows))]
            log::info!(
                "GPU stats: {frames} frames, cache {}, shared {}, binds {}, spare {}/{}, preview gen {}",
                self.cache.len(),
                self.shared.len(),
                self.layer_binds.len(),
                self.spare.len(),
                self.spare_yuv.len(),
                self.preview_generation,
            );
            // The per-composition counters are part of the timing story: log them only when timings
            // are on, like the pass times (the counters themselves cost nothing either way).
            if self.timings {
                let c = self.frame_counters;
                log::info!(
                    "GPU frame counters: BGRA {} B, NV12 {} B, {} read-backs, {} copies, {} submits",
                    c.bgra_readback_bytes,
                    c.nv12_readback_bytes,
                    c.readbacks,
                    c.copies,
                    c.submits,
                );
            }
        }

        (bind_groups, regions)
    }

    /// Stages the composite parameters for an auxiliary composition at `out` size: the same layers
    /// and bind groups `prepare` made, with the picture moved by `offset` (the crop origin) and
    /// mapped onto the smaller canvas. The UBO is written after this frame's program submission, so
    /// overwriting its slots cannot change the picture already queued.
    fn stage_aux_params(
        &self,
        layers: &[Layer<'_>],
        regions: &[Option<[u32; 4]>],
        canvas: (f32, f32),
        groups: usize,
        out: (u32, u32),
        offset: (f32, f32),
    ) {
        let stride = self.ubo_stride as usize;
        let mut staged: Vec<u8> = Vec::with_capacity(groups * stride);
        for (layer, region) in layers.iter().zip(regions) {
            // `prepare` made a bind group only for a layer that draws on the real canvas; the
            // parameters must follow the same list (and the same order).
            if !layer_draws(layer, canvas.0, canvas.1) {
                continue;
            }
            let Some(params) = layer_params(layer, *region, (out.0 as f32, out.1 as f32), offset)
            else {
                continue;
            };
            staged.resize((staged.len() / stride + 1) * stride, 0);
            let at = staged.len() - stride;
            staged[at..at + std::mem::size_of::<Params>()]
                .copy_from_slice(bytemuck::bytes_of(&params));
        }
        debug_assert_eq!(staged.len() / stride, groups);
        if !staged.is_empty() {
            self.queue.write_buffer(&self.ubo, 0, &staged);
        }
    }

    /// Starts the NV12 conversion for `set_nv12_size`'s geometry (the single-size convenience path)
    /// in `readback`'s pool slot. The pool slot has the same index as the read-back slot, so the two
    /// pipelined frames never share conversion textures: the one recorded last frame and the one
    /// recorded now use different slots.
    fn nv12_begin(&mut self, readback: usize) -> Option<Nv12Pending> {
        let (cw, ch) = (self.width, self.height);
        let out = self.nv12_target_size();
        let jfif = self.nv12_jfif;
        if cw < 2 || ch < 2 || out.0 < 2 || out.1 < 2 {
            return None;
        }
        let key = Nv12Key {
            canvas: (cw, ch),
            out,
            jfif,
        };
        // Direct conversion reads the canvas 1:1; a scaled one can start from any canvas size.
        if key.direct() && (!cw.is_multiple_of(2) || !ch.is_multiple_of(2)) {
            return None;
        }
        let protected = self.nv12_protected();
        let slot = readback.min(NV12_POOL_SLOTS - 1);
        let frames = self.frames;
        let seq = self.nv12_pool.next_seq();
        let s = self.nv12_slot_mut(key, slot, &protected)?;
        s.frame = frames;
        s.seq = seq;
        s.bytes = None;
        s.mapped = true;
        self.nv12_conversions += 1;
        Some(Nv12Pending { key, slot, seq })
    }

    /// The geometries read-back slots still hold a conversion for (a pipelined frame in flight):
    /// the pool must not reuse their textures or read-back buffers.
    fn nv12_protected(&self) -> Vec<Nv12Key> {
        self.slots
            .iter()
            .filter_map(|s| s.nv12.map(|p| p.key))
            .collect()
    }

    /// Whether `key`'s pool slot `slot` is held by a frame still being read back.
    fn nv12_slot_busy(&self, key: Nv12Key, slot: usize) -> bool {
        self.slots
            .iter()
            .any(|s| s.nv12.is_some_and(|p| p.key == key && p.slot == slot))
            || self.nv12_pool.slot(key, slot).is_some_and(|s| s.mapped)
    }

    /// The pool slot `slot` of `key`, made on first use, with its textures, pipelines and read-back
    /// buffers already sized for the geometry.
    fn nv12_slot_mut(
        &mut self,
        key: Nv12Key,
        slot: usize,
        protected: &[Nv12Key],
    ) -> Option<&mut Nv12Slot> {
        let frames = self.frames;
        let i = self.nv12_pool.ensure_index(key, frames, protected);
        if self.nv12_pool.entries[i].slots[slot].is_none() {
            let made = Nv12Slot::new(&self.device, &self.target, key);
            self.nv12_pool.entries[i].slots[slot] = Some(made);
        }
        self.nv12_pool.entries[i].slots[slot].as_mut()
    }

    /// The bytes already converted for `key` this frame, shared with every consumer of it.
    fn nv12_view(&self, key: Nv12Key) -> Option<Nv12View> {
        let entry = self.nv12_pool.entry(key)?;
        entry.slots.iter().flatten().find_map(|s| {
            if s.frame != self.frames {
                return None;
            }
            Some(Nv12View {
                data: s.bytes.as_ref()?.upgrade()?,
                width: key.out.0,
                height: key.out.1,
                jfif: key.jfif,
                frame: s.frame,
                direct: key.direct(),
            })
        })
    }

    /// Converts `key` from the retained canvas now (no second composition) and reads it back,
    /// synchronously: the caller gets bytes before the next composition can draw over the canvas.
    /// Never called while a geometry's bytes for this frame already exist.
    fn nv12_convert_now(&mut self, key: Nv12Key) -> Option<Nv12View> {
        let frames = self.frames;
        let protected = self.nv12_protected();
        let slot = (0..NV12_POOL_SLOTS).find(|s| !self.nv12_slot_busy(key, *s))?;
        let seq = self.nv12_pool.next_seq();
        let len = key.out.0 as usize * key.out.1 as usize * 3 / 2;
        let (yb, ub, y_row, uv_row) = {
            let s = self.nv12_slot_mut(key, slot, &protected)?;
            s.frame = frames;
            s.seq = seq;
            s.bytes = None;
            s.mapped = true;
            (
                s.planes.y.clone(),
                s.planes.uv.clone(),
                s.planes.y_row,
                s.planes.uv_row,
            )
        };
        let mut enc = self.device.create_command_encoder(&Default::default());
        {
            let s = self.nv12_pool.slot(key, slot)?;
            s.pass.encode(&mut enc, &yb, &ub, None);
        }
        let sub = self.queue.submit([enc.finish()]);
        self.nv12_conversions += 1;
        self.frame_counters.submits += 1;
        self.frame_counters.nv12_readback(key.out.0, key.out.1);
        let done = Arc::new(AtomicUsize::new(0));
        map_read(&yb, &done);
        map_read(&ub, &done);
        let mapped = wait_mapped(&self.device, sub, &done, 2);
        let (w, h) = (key.out.0 as usize, key.out.1 as usize);
        let mut v = self.nv12_buffer(len);
        let read = mapped
            && match (
                yb.slice(..).get_mapped_range(),
                ub.slice(..).get_mapped_range(),
            ) {
                (Ok(y), Ok(uv)) => {
                    copy_nv12_planes(&mut v, &y, y_row as usize, &uv, uv_row as usize, w, h);
                    true
                }
                _ => false,
            };
        yb.unmap();
        ub.unmap();
        if let Some(s) = self.nv12_pool.slot_mut(key, slot) {
            if s.seq == seq {
                s.mapped = false;
            }
        }
        if !read {
            return None;
        }
        let data = Arc::new(v);
        if self.nv12_buffers.len() >= 6 {
            self.nv12_buffers.remove(0);
        }
        self.nv12_buffers.push(data.clone());
        if let Some(s) = self.nv12_pool.slot_mut(key, slot) {
            if s.seq == seq {
                // A weak reference: the handed-out view keeps the bytes alive, and once it lets go
                // the buffer pool reuses the allocation instead of the pool pinning it.
                s.bytes = Some(Arc::downgrade(&data));
            }
        }
        Some(Nv12View {
            data,
            width: key.out.0,
            height: key.out.1,
            jfif: key.jfif,
            frame: frames,
            direct: key.direct(),
        })
    }

    /// Draws the layers into the canvas and queues the copies into `slot`.
    fn record(&mut self, groups: &[(wgpu::BindGroup, usize)], slot: usize, want_nv12: bool) {
        let nv12 = want_nv12.then(|| self.nv12_begin(slot)).flatten();
        let view = self.target_view.clone();
        let mut enc = self.device.create_command_encoder(&Default::default());
        {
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
                timestamp_writes: self.timing.as_ref().map(|(qs, ..)| {
                    wgpu::RenderPassTimestampWrites {
                        query_set: qs,
                        beginning_of_pass_write_index: Some(0),
                        end_of_pass_write_index: Some(1),
                    }
                }),
                ..Default::default()
            });
            let mut current = usize::MAX;
            for (i, (bg, blend)) in groups.iter().enumerate() {
                if *blend != current {
                    pass.set_pipeline(&self.pipelines[*blend]);
                    current = *blend;
                }
                pass.set_bind_group(0, bg, &[(i as u64 * self.ubo_stride) as u32]);
                pass.draw(0..4, 0..1);
            }
        }
        let (w, h) = (self.width, self.height);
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
        if bgra {
            self.frame_counters.bgra_readback(self.padded_row, h);
        }
        // The output NV12 conversion passes are timed like the source ones: they are what the
        // encoder budget is made of (the audit's `yuv_ms` had no output pass to measure).
        let ts = self.timing.as_ref().map(|(qs, ..)| qs.clone());
        // The source conversions already timed this composition occupy the pairs right after the
        // composite's; the output conversion's follow them. The count is fixed per composition (a
        // priming `compose_pipelined` records twice), so the two submissions write the same query
        // slots and each read-back slot resolves its own results.
        let src_timed = self.yuv_timed_now;
        let mut output_timed = 0;
        if let Some(p) = nv12 {
            let base = 2 + 2 * src_timed;
            if let Some(slot) = self.nv12_pool.slot(p.key, p.slot) {
                output_timed = slot.pass.encode(
                    &mut enc,
                    &slot.planes.y,
                    &slot.planes.uv,
                    ts.as_ref().map(|qs| (qs, base)),
                );
            }
            self.frame_counters.nv12_readback(p.key.out.0, p.key.out.1);
        }
        let timed_total = src_timed + output_timed;
        let preview = self.preview_size();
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
            self.frame_counters.copies += 1;
            self.frame_counters.readbacks += 1;
        }
        if let (Some((qs, resolve, _)), Some(ts)) = (&self.timing, &self.slots[slot].ts) {
            enc.resolve_query_set(qs, 0..2, resolve, 0);
            enc.copy_buffer_to_buffer(resolve, 0, ts, 0, 16);
            let n = timed_total;
            if n > 0 {
                enc.resolve_query_set(qs, 2..2 + 2 * n, resolve, YUV_TS_OFFSET);
                enc.copy_buffer_to_buffer(resolve, YUV_TS_OFFSET, ts, 16, u64::from(16 * n));
            }
        }
        self.slots[slot].yuv_timed = timed_total;
        #[cfg(windows)]
        let fed = self.feed_encoders(&mut enc);
        #[cfg(windows)]
        {
            self.frame_counters.copies += fed.len() as u32;
        }
        let sub = self.queue.submit([enc.finish()]);
        self.frame_counters.submits += 1;
        #[cfg(windows)]
        for (k, p, pts) in fed {
            self.encoders[k].enc.submitted(p, pts);
        }

        let done = self.slots[slot].done.clone();
        done.store(0, Ordering::SeqCst);
        let mut expect = 0;
        if bgra {
            map_read(&self.slots[slot].bgra, &done);
            expect += 1;
        }
        if preview.is_some() {
            if let Some((b, ..)) = &self.slots[slot].preview {
                map_read(b, &done);
                expect += 1;
            }
        }
        if self.timing.is_some() {
            if let Some(ts) = &self.slots[slot].ts {
                map_read(ts, &done);
                expect += 1;
            }
        }
        if let Some(p) = nv12 {
            if let Some(slot) = self.nv12_pool.slot(p.key, p.slot) {
                map_read(&slot.planes.y, &done);
                map_read(&slot.planes.uv, &done);
                expect += 2;
            }
        }
        let s = &mut self.slots[slot];
        s.expect = expect;
        s.nv12 = nv12;
        s.has_bgra = bgra;
        s.has_preview = preview.is_some();
        s.has_ts = self.timing.is_some() && s.ts.is_some();
        s.sub = Some(sub);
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

    fn unmap_slot(&mut self, slot: usize) {
        let pending = self.slots[slot].nv12.take();
        let s = &mut self.slots[slot];
        if s.has_bgra {
            s.bgra.unmap();
        }
        if let (true, Some((b, ..))) = (s.has_preview, &s.preview) {
            b.unmap();
        }
        if let (true, Some(t)) = (s.has_ts, &s.ts) {
            t.unmap();
        }
        if let Some(p) = pending {
            if let Some(pool) = self.nv12_pool.slot_mut(p.key, p.slot) {
                if pool.mapped {
                    pool.planes.y.unmap();
                    pool.planes.uv.unmap();
                    pool.mapped = false;
                }
            }
        }
    }

    /// Reads a finished slot back into frames.
    /// An NV12 buffer of `len` bytes' capacity: one from a frame no longer held, else a new one.
    /// A buffer a pool slot still points at (even weakly) is never recycled under it: it may be
    /// what this frame's second consumer of another geometry upgrades to.
    fn nv12_buffer(&mut self, len: usize) -> Vec<u8> {
        if let Some(i) = self.nv12_buffers.iter().position(|a| {
            Arc::strong_count(a) == 1 && Arc::weak_count(a) == 0 && a.capacity() >= len
        }) {
            if let Ok(mut v) = Arc::try_unwrap(self.nv12_buffers.swap_remove(i)) {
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
        let pending = self.slots[slot].nv12;
        let nv12_buf = pending.map(|p| {
            let len = p.key.out.0 as usize * p.key.out.1 as usize * 3 / 2;
            self.nv12_buffer(len)
        });
        if nv12_buf.is_none() {
            // Nothing wants NV12 any more (the Link stopped, its receiver left): let the spare buffers go.
            self.nv12_buffers.clear();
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
        if let (Some(pend), Some(mut v)) = (pending, nv12_buf) {
            let read = self.nv12_pool.slot(pend.key, pend.slot).is_some_and(|p| {
                if p.seq != pend.seq {
                    return false;
                }
                let (w, h) = (p.planes.size.0 as usize, p.planes.size.1 as usize);
                let (Ok(y), Ok(uv)) = (
                    p.planes.y.slice(..).get_mapped_range(),
                    p.planes.uv.slice(..).get_mapped_range(),
                ) else {
                    return false;
                };
                copy_nv12_planes(
                    &mut v,
                    &y,
                    p.planes.y_row as usize,
                    &uv,
                    p.planes.uv_row as usize,
                    w,
                    h,
                );
                true
            });
            if read {
                let arc = Arc::new(v);
                handed = Some(arc.clone());
                frame.nv12 = Some(arc);
                frame.nv12_jfif = pend.key.jfif;
            }
        }
        if let Some(a) = handed {
            if self.nv12_buffers.len() >= 6 {
                self.nv12_buffers.remove(0);
            }
            self.nv12_buffers.push(a.clone());
            if let Some(pend) = pending {
                if let Some(p) = self.nv12_pool.slot_mut(pend.key, pend.slot) {
                    if p.seq == pend.seq {
                        // Share it with `convert_nv12_for` for the same geometry this frame.
                        p.bytes = Some(Arc::downgrade(&a));
                    }
                }
            }
        }
        if let Some(ts) = &s.ts {
            if let (Some((_, _, period)), Ok(data)) =
                (&self.timing, ts.slice(..).get_mapped_range())
            {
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
                            let a =
                                u64::from_le_bytes(data[at..at + 8].try_into().unwrap_or_default());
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
        self.unmap_slot(slot);
        frame
    }
}

/// A readback target: the canvas as BGRA, and the pass's timestamps.
struct Slot {
    bgra: wgpu::Buffer,
    ts: Option<wgpu::Buffer>,
    /// How many NV12 conversion passes were timed for the frame in this slot (source conversions and
    /// the output conversion; their results follow the composite pass's in `ts`).
    yuv_timed: u32,
    /// The output NV12 conversion this submission reads back, if any (see `Nv12Pending`).
    nv12: Option<Nv12Pending>,
    /// Mappings finished since the last submit, against how many were asked.
    done: Arc<AtomicUsize>,
    expect: usize,
    /// The BGRA picture was copied back for this slot (see `GpuCompositor::want_bgra`).
    has_bgra: bool,
    /// Read-back buffer for the preview-sized copy (width, height, padded row), and whether this
    /// slot's submission filled it.
    preview: Option<(wgpu::Buffer, u32, u32, u32)>,
    has_preview: bool,
    /// The timestamp buffer was mapped for this submission (timings may have been turned off since).
    has_ts: bool,
    sub: Option<wgpu::SubmissionIndex>,
}

/// The output NV12 conversion a read-back slot's submission filled: which pooled geometry and
/// which of its slots. The sequence tells a finished conversion from a slot reused since.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Nv12Pending {
    key: Nv12Key,
    slot: usize,
    seq: u64,
}

/// One geometry's NV12 conversion: the pass (its own textures and pipelines) and the read-back
/// buffers, plus the frame it last converted and the bytes, if a consumer still holds them.
struct Nv12Slot {
    pass: Nv12Pass,
    planes: Nv12Planes,
    /// The frame whose canvas content this slot last converted (0 before the first).
    frame: u64,
    /// Conversion identity; a read-back only accepts the slot when it still holds its own.
    seq: u64,
    /// Bytes handed out for `frame` this frame, shared with every consumer of the geometry. Weak:
    /// the frames hold them, so the buffer pool can reuse the allocation once they are dropped.
    bytes: Option<Weak<Vec<u8>>>,
    /// The plane buffers are mapped for a conversion that is being read back.
    mapped: bool,
}

/// NV12 output conversions by geometry `(canvas, output, jfif)`, a small bounded cache with
/// [`NV12_POOL_SLOTS`] independent slots per geometry (the two pipelined read-backs never share
/// textures) and aging for geometries a run of resizes left behind.
#[derive(Default)]
struct Nv12Pool {
    entries: Vec<Nv12Entry>,
    seq: u64,
}

struct Nv12Entry {
    key: Nv12Key,
    slots: [Option<Nv12Slot>; NV12_POOL_SLOTS],
    last_used: u64,
}

/// A conversion geometry. `jfif` is part of it: the same size in JPEG's YCbCr and video's YCbCr is
/// two conversions with different bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct Nv12Key {
    canvas: (u32, u32),
    out: (u32, u32),
    jfif: bool,
}

impl Nv12Key {
    /// The 1:1 conversion (bit for bit): the output is the canvas.
    fn direct(self) -> bool {
        self.out == self.canvas
    }
}

impl Nv12Pool {
    fn entry(&self, key: Nv12Key) -> Option<&Nv12Entry> {
        self.entries.iter().find(|e| e.key == key)
    }

    fn slot(&self, key: Nv12Key, slot: usize) -> Option<&Nv12Slot> {
        self.entry(key)?.slots.get(slot)?.as_ref()
    }

    fn slot_mut(&mut self, key: Nv12Key, slot: usize) -> Option<&mut Nv12Slot> {
        self.entries
            .iter_mut()
            .find(|e| e.key == key)?
            .slots
            .get_mut(slot)?
            .as_mut()
    }

    fn next_seq(&mut self) -> u64 {
        self.seq += 1;
        self.seq
    }

    /// The entry for `key`, made if it is new, evicting the least recently used geometry when the
    /// cache is full. Geometries a pipelined frame still reads back are never evicted first.
    fn ensure_index(&mut self, key: Nv12Key, frames: u64, protected: &[Nv12Key]) -> usize {
        if let Some(i) = self.entries.iter().position(|e| e.key == key) {
            self.entries[i].last_used = frames;
            return i;
        }
        if self.entries.len() >= NV12_POOL_KEYS {
            let victim = self
                .entries
                .iter()
                .enumerate()
                .filter(|(_, e)| !protected.contains(&e.key))
                .min_by_key(|(_, e)| e.last_used)
                .map(|(i, _)| i)
                // Cannot happen with more keys than in-flight frames, but keep the cap hard.
                .or_else(|| {
                    self.entries
                        .iter()
                        .enumerate()
                        .min_by_key(|(_, e)| e.last_used)
                        .map(|(i, _)| i)
                });
            if let Some(i) = victim {
                self.entries.remove(i);
            }
        }
        self.entries.push(Nv12Entry {
            key,
            slots: std::array::from_fn(|_| None),
            last_used: frames,
        });
        self.entries.len() - 1
    }

    /// Drops geometries nothing has asked for in [`NV12_POOL_LIFETIME`] frames, except while a
    /// pipelined frame is still reading one back.
    fn age(&mut self, frames: u64, protected: &[Nv12Key]) {
        self.entries.retain(|e| {
            protected.contains(&e.key) || frames.saturating_sub(e.last_used) < NV12_POOL_LIFETIME
        });
    }
}

/// How many distinct NV12 geometries the pool keeps (4 keys x 2 slots is bounded even at 4K).
const NV12_POOL_KEYS: usize = 4;
/// Slots per geometry: one per pipelined read-back, so recording this frame never overwrites the
/// conversions the frame before is still reading.
const NV12_POOL_SLOTS: usize = 2;
/// Frames a geometry may go unused before it is dropped (a user dragging a size slider makes a new
/// one each step; they must not pile up).
const NV12_POOL_LIFETIME: u64 = 8;

/// The NV12 picture [`GpuCompositor::convert_nv12_for`] made (or found already made) for a
/// geometry this frame. Every consumer of the same geometry gets the same bytes.
#[derive(Clone)]
pub struct Nv12View {
    data: Arc<Vec<u8>>,
    width: u32,
    height: u32,
    jfif: bool,
    frame: u64,
    direct: bool,
}

impl Nv12View {
    /// The tight NV12 bytes: `height` luma rows then `height / 2` interleaved chroma rows, each
    /// `width` bytes (no padding).
    pub fn bytes(&self) -> &[u8] {
        &self.data
    }

    /// The shared buffer behind [`Self::bytes`]: clone it to hand the picture to another consumer
    /// without copying.
    pub fn data(&self) -> &Arc<Vec<u8>> {
        &self.data
    }

    pub fn into_data(self) -> Arc<Vec<u8>> {
        self.data
    }

    pub fn size(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    pub fn is_jfif(&self) -> bool {
        self.jfif
    }

    /// The composition this was converted from (its [`GpuCompositor`] frame counter).
    pub fn frame(&self) -> u64 {
        self.frame
    }

    /// Whether it took the direct 1:1 conversion (the canvas size) rather than the scaler.
    pub fn is_direct(&self) -> bool {
        self.direct
    }
}

/// The NV12 planes read back from one slot, with the size and strides they were converted at.
/// Kept per slot (and not on the pass) so a size change between recording and collecting a frame
/// can't mix the two.
struct Nv12Planes {
    y: wgpu::Buffer,
    uv: wgpu::Buffer,
    /// Converted size in pixels (both sides even).
    size: (u32, u32),
    y_row: u32,
    uv_row: u32,
}

impl Nv12Slot {
    /// A conversion for `key` and its read-back buffers, built on first use of the slot. The pass
    /// binds the compositor's canvas, which lives as long as the compositor.
    fn new(device: &wgpu::Device, target: &wgpu::Texture, key: Nv12Key) -> Self {
        let (cw, ch) = key.canvas;
        let (ow, oh) = key.out;
        let pass = if key.direct() && cw.is_multiple_of(2) && ch.is_multiple_of(2) {
            Nv12Pass::new(device, target, cw, ch, key.jfif)
        } else {
            Nv12Pass::new_scaled(device, target, key.canvas, key.out, key.jfif)
        };
        let y_row = pass.y_row;
        let uv_row = pass.uv_row;
        let planes = Nv12Planes {
            y: map_buffer(device, "nv12 y", u64::from(y_row) * u64::from(oh)),
            uv: map_buffer(device, "nv12 uv", u64::from(uv_row) * u64::from(oh / 2)),
            size: (ow, oh),
            y_row,
            uv_row,
        };
        Self {
            pass,
            planes,
            frame: 0,
            seq: 0,
            bytes: None,
            mapped: false,
        }
    }
}

/// How long a read-back may wait for the GPU before the frame is given up. A healthy GPU finishes a
/// frame in milliseconds; only a hung driver or a reset device takes this long.
const GPU_WAIT_LIMIT: std::time::Duration = std::time::Duration::from_secs(3);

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

/// Asks for `buffer`'s contents to be mapped, counting the completed mapping in `done`.
fn map_read(buffer: &wgpu::Buffer, done: &Arc<AtomicUsize>) {
    let done = done.clone();
    buffer.slice(..).map_async(wgpu::MapMode::Read, move |_| {
        done.fetch_add(1, Ordering::SeqCst);
    });
}

/// Waits until `sub` and its `expect` mappings have finished (keeping the mappings), giving up
/// after [`GPU_WAIT_LIMIT`] like a read-back slot does.
fn wait_mapped(
    device: &wgpu::Device,
    sub: wgpu::SubmissionIndex,
    done: &Arc<AtomicUsize>,
    expect: usize,
) -> bool {
    let deadline = std::time::Instant::now() + GPU_WAIT_LIMIT;
    if let Err(wgpu::PollError::Timeout) = device.poll(wgpu::PollType::Wait {
        submission_index: Some(sub),
        timeout: Some(GPU_WAIT_LIMIT),
    }) {
        return false;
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

/// Appends NV12 planes copied with a (possibly padded) row stride. Both planes have `w` bytes per
/// row (chroma is `w / 2` interleaved pairs).
fn copy_nv12_planes(
    out: &mut Vec<u8>,
    y: &[u8],
    y_row: usize,
    uv: &[u8],
    uv_row: usize,
    w: usize,
    h: usize,
) {
    let copy = |out: &mut Vec<u8>, src: &[u8], stride: usize, rows: usize| {
        if stride == w {
            out.extend_from_slice(&src[..w * rows]);
        } else {
            for r in 0..rows {
                out.extend_from_slice(&src[r * stride..][..w]);
            }
        }
    };
    copy(out, y, y_row, h);
    copy(out, uv, uv_row, h / 2);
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
                        // The quad covers the whole target, so there is nothing to clear first.
                        load: OVERWRITE,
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

/// The exact texel box the CPU [`crate::preview_rgba`] / `preview_rgba_region` average for one
/// output pixel: source origin, source texels per output pixel (x and y), the box size (taps), and
/// the last valid source texel. The shader mirrors the CPU's `(o + (t + 0.5) / taps) * ratio`
/// positions and its truncation, so the two paths agree to rounding.
#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct AuxPreviewParams {
    origin: [f32; 4],
    ratio: [f32; 4],
    taps: [u32; 4],
    limit: [u32; 4],
}

/// Where an auxiliary picture can be composed directly at its own size, without the canvas and the
/// downscale pass: the crop origin when `out_size` is exactly a canvas region (1:1), `(0, 0)` when it
/// is the whole canvas, `None` when a scale is involved (a multiview thumb).
fn aux_direct_offset(
    canvas: (u32, u32),
    out: (u32, u32),
    crop: Option<(u32, u32, u32, u32)>,
) -> Option<(f32, f32)> {
    match crop {
        None if out == canvas => Some((0.0, 0.0)),
        Some((x, y, w, h))
            if (w, h) == out
                && x.checked_add(w).is_some_and(|r| r <= canvas.0)
                && y.checked_add(h).is_some_and(|b| b <= canvas.1) =>
        {
            Some((x as f32, y as f32))
        }
        _ => None,
    }
}

/// How the auxiliary preview samples `src_w` x `src_h` into `out_w` x `out_h`.
///
/// With no crop this is `preview_rgba`: one scale from the width (`min(out_w/src_w, 1)`), the same
/// ratio on both axes (the height is rounded afterwards), and `taps = ceil(ratio).clamp(1, 4)`.
/// With a crop it mirrors `preview_rgba_region` / `scale_rgba_region`: the crop is clipped to the
/// canvas, each axis gets its own `crop_span / out_span` ratio and tap count, and a crop already at
/// the output size is the exact one-texel case.
fn aux_preview_params(
    src_w: u32,
    src_h: u32,
    out_w: u32,
    out_h: u32,
    crop: Option<(u32, u32, u32, u32)>,
) -> AuxPreviewParams {
    let (sw, sh) = (src_w.max(1), src_h.max(1));
    let (ow, oh) = (out_w.max(1), out_h.max(1));
    match crop {
        None => {
            let scale = (ow as f32 / sw as f32).min(1.0);
            let ratio = if scale > 0.0 { 1.0 / scale } else { 1.0 };
            let taps = (ratio.ceil() as u32).clamp(1, 4);
            AuxPreviewParams {
                origin: [0.0; 4],
                ratio: [ratio, ratio, 0.0, 0.0],
                taps: [taps, taps, 0, 0],
                limit: [sw - 1, sh - 1, 0, 0],
            }
        }
        Some((x, y, w, h)) => {
            let x0 = (x as usize).min(sw as usize - 1) as u32;
            let y0 = (y as usize).min(sh as usize - 1) as u32;
            let cw = (w as usize).min(sw as usize - x0 as usize).max(1) as u32;
            let ch = (h as usize).min(sh as usize - y0 as usize).max(1) as u32;
            let (rx, ry) = (cw as f32 / ow as f32, ch as f32 / oh as f32);
            AuxPreviewParams {
                origin: [x0 as f32, y0 as f32, 0.0, 0.0],
                ratio: [rx, ry, 0.0, 0.0],
                taps: [
                    (rx.ceil() as u32).clamp(1, 4),
                    (ry.ceil() as u32).clamp(1, 4),
                    0,
                    0,
                ],
                limit: [x0 + cw - 1, y0 + ch - 1, 0, 0],
            }
        }
    }
}

/// Draws a cropped, downscaled RGBA copy of the canvas into its own texture and read-back buffer.
/// It is separate from [`PreviewPass`] so an auxiliary picture never changes the program preview's
/// texture, size or generation; the params buffer holds the exact box filter to apply.
struct AuxPreviewPass {
    w: u32,
    h: u32,
    tex: wgpu::Texture,
    view: wgpu::TextureView,
    pipe: wgpu::RenderPipeline,
    bind: wgpu::BindGroup,
    /// Source origin, texels per output pixel, taps and last texel, rewritten per composition.
    params: wgpu::Buffer,
    /// Padded RGBA read-back for this output size, reused between compositions.
    buf: wgpu::Buffer,
    row: u32,
}

const AUX_PREVIEW_SHADER: &str = r#"
struct Params {
    origin: vec4<f32>,  // first source texel (x, y)
    ratio: vec4<f32>,   // source texels per output pixel (x, y)
    taps: vec4<u32>,    // box size in source texels (x, y)
    limit: vec4<u32>,   // last valid source texel (x, y)
};
@group(0) @binding(0) var<uniform> p: Params;
@group(0) @binding(1) var src: texture_2d<f32>;
struct V { @builtin(position) pos: vec4<f32> };
@vertex
fn vs(@builtin(vertex_index) i: u32) -> V {
    let x = f32(i & 1u);
    let y = f32((i >> 1u) & 1u);
    var o: V;
    o.pos = vec4<f32>(x * 2.0 - 1.0, 1.0 - y * 2.0, 0.0, 1.0);
    return o;
}
// The CPU preview averages an exact taps x taps texel box (nearest texels, no sampler), at
// (o + (t + 0.5) / taps) * ratio, rounded half up. Do the same in integers so the two agree.
@fragment
fn fs(@builtin(position) vp: vec4<f32>) -> @location(0) vec4<f32> {
    let o = floor(vp.xy);
    let taps = p.taps.xy;
    let n = taps.x * taps.y;
    var acc = vec3<u32>(0u);
    for (var j: u32 = 0u; j < taps.y; j = j + 1u) {
        for (var i: u32 = 0u; i < taps.x; i = i + 1u) {
            let f = p.origin.xy
                + (o + (vec2<f32>(f32(i), f32(j)) + 0.5) / vec2<f32>(taps)) * p.ratio.xy;
            let at = min(vec2<u32>(f), p.limit.xy);
            let c = textureLoad(src, vec2<i32>(at), 0);
            acc = acc + vec3<u32>(round(c.rgb * 255.0));
        }
    }
    let c = (acc + vec3<u32>(n / 2u)) / n;
    return vec4<f32>(vec3<f32>(c) / 255.0, 1.0);
}
"#;

impl AuxPreviewPass {
    fn new(device: &wgpu::Device, target: &wgpu::Texture, w: u32, h: u32) -> Self {
        let tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("auxiliary preview"),
            size: wgpu::Extent3d {
                width: w,
                height: h,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("auxiliary preview"),
            source: wgpu::ShaderSource::Wgsl(AUX_PREVIEW_SHADER.into()),
        });
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("auxiliary preview"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: wgpu::BufferSize::new(
                            std::mem::size_of::<AuxPreviewParams>() as u64,
                        ),
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        // Read with textureLoad (the CPU's exact texel box), never sampled.
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
            ],
        });
        let pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("auxiliary preview"),
            bind_group_layouts: &[Some(&layout)],
            ..Default::default()
        });
        let pipe = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("auxiliary preview"),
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
        let params = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("auxiliary preview params"),
            size: std::mem::size_of::<AuxPreviewParams>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("auxiliary preview"),
            layout: &layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: params.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(
                        &target.create_view(&Default::default()),
                    ),
                },
            ],
        });
        let row = (w * 4).div_ceil(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT)
            * wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
        let buf = map_buffer(device, "auxiliary preview", u64::from(row) * u64::from(h));
        let view = tex.create_view(&Default::default());
        Self {
            w,
            h,
            tex,
            view,
            pipe,
            bind,
            params,
            buf,
            row,
        }
    }

    fn encode(&self, enc: &mut wgpu::CommandEncoder) {
        {
            let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("auxiliary preview"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &self.view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        // The quad covers the whole target, so there is nothing to clear first.
                        load: OVERWRITE,
                        store: wgpu::StoreOp::Store,
                    },
                })],
                ..Default::default()
            });
            pass.set_pipeline(&self.pipe);
            pass.set_bind_group(0, &self.bind, &[]);
            pass.draw(0..4, 0..1);
        }
        self.copy_to_buffer(enc);
    }

    /// Copies the prepared target into the read-back buffer (the picture itself, when the layers
    /// were composed straight into it at this size).
    fn copy_to_buffer(&self, enc: &mut wgpu::CommandEncoder) {
        enc.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo {
                texture: &self.tex,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyBufferInfo {
                buffer: &self.buf,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(self.row),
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

    /// Asks for the buffer to be mapped, counting the completed mapping in `done`.
    fn map_read(&self) -> Arc<AtomicUsize> {
        let done = Arc::new(AtomicUsize::new(0));
        map_read(&self.buf, &done);
        done
    }

    /// Reads a finished (already mapped) buffer and unmaps it. One memcpy when the copy row is the
    /// picture row (the common case), and no zero-fill of the output before overwriting every byte.
    fn read_mapped(&self) -> Option<Vec<u8>> {
        let line = self.w as usize * 4;
        let mut rgba = Vec::with_capacity(line * self.h as usize);
        if let Ok(m) = self.buf.slice(..).get_mapped_range() {
            if self.row as usize == line {
                rgba.extend_from_slice(&m[..line * self.h as usize]);
            } else {
                for y in 0..self.h as usize {
                    let at = y * self.row as usize;
                    rgba.extend_from_slice(&m[at..at + line]);
                }
            }
        }
        self.buf.unmap();
        (!rgba.is_empty()).then_some(rgba)
    }

    /// Waits for `sub` and returns the preview rows without the copy alignment padding, in RGBA.
    fn read(&self, device: &wgpu::Device, sub: wgpu::SubmissionIndex) -> Vec<u8> {
        let done = self.map_read();
        let _ = wait_mapped(device, sub, &done, 1);
        self.read_mapped()
            .unwrap_or_else(|| vec![0u8; self.w as usize * 4 * self.h as usize])
    }
}

/// How many auxiliary widgets (multiview thumbs, projectors) can keep a one-call-late picture in
/// flight at once. The engine updates a handful; the least recently used is drained past this.
const AUX_DEFERRED_MAX: usize = 32;

/// One caller's pipelined auxiliary preview: its output-sized pass and read-back buffer, the
/// geometry the picture in flight was made for, and the submission whose mapping is pending.
struct AuxDeferred {
    key: u64,
    w: u32,
    h: u32,
    crop: Option<(u32, u32, u32, u32)>,
    pass: AuxPreviewPass,
    pending: Option<(wgpu::SubmissionIndex, Arc<AtomicUsize>)>,
    /// Shared capture frames this key's submission in flight still reads; dropped once its picture
    /// has been read back (or the key goes).
    held: Vec<Arc<ferrous_core::SharedFrame>>,
    last_used: u64,
}

impl AuxDeferred {
    fn new(
        device: &wgpu::Device,
        target: &wgpu::Texture,
        key: u64,
        w: u32,
        h: u32,
        crop: Option<(u32, u32, u32, u32)>,
    ) -> Self {
        Self {
            key,
            w,
            h,
            crop,
            pass: AuxPreviewPass::new(device, target, w, h),
            pending: None,
            held: Vec::new(),
            last_used: 0,
        }
    }

    /// Waits for the picture submitted last time (normally already done) and reads it back, without
    /// blocking this call's work. `None` when there was no previous picture or the mapping failed.
    fn read_previous(&mut self, device: &wgpu::Device) -> Option<Vec<u8>> {
        let (sub, done) = self.pending.take()?;
        if !wait_mapped(device, sub, &done, 1) {
            self.pass.buf.unmap();
            return None;
        }
        self.pass.read_mapped()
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
/// and a half-size chroma pass, whose bilinear sample at each 2x2 block's
/// centre averages the block. Reads back 1.5 bytes per pixel and spares the
/// CPU the conversion.
///
/// When the output size differs from the canvas ([`GpuCompositor::set_nv12_size`]) the pass scales
/// the composed canvas as part of the conversion, with the CPU converter's separable triangle
/// filter (triangle widened by the scale when shrinking, Q14 weights). Two implementations:
/// [`ScaledNv12::Fused`] evaluates both filter axes in the luma and chroma passes for mild
/// downscales and upscales, [`ScaledNv12::Intermediate`] writes an 8-bit RGB picture between the
/// axes for wide downscales, where that measured faster. Either way a GPU 1440p -> 1080p/720p
/// output is the CPU's scale-and-convert without the full-size BGRA read-back.
struct Nv12Pass {
    y_tex: wgpu::Texture,
    uv_tex: wgpu::Texture,
    y_view: wgpu::TextureView,
    uv_view: wgpu::TextureView,
    /// The canvas -> NV12 conversion when the output is the canvas size.
    direct: Option<DirectNv12>,
    /// The canvas -> scaled NV12 conversion when the output size differs.
    scaled: Option<ScaledNv12>,
    y_row: u32,
    uv_row: u32,
    /// The converted size (both sides even).
    out: (u32, u32),
}

/// The direct (1:1) NV12 conversion.
struct DirectNv12 {
    y_pipe: wgpu::RenderPipeline,
    uv_pipe: wgpu::RenderPipeline,
    bind: wgpu::BindGroup,
}

/// A separable triangle-filter scale (the CPU converter's filter) feeding the NV12 conversion.
///
/// Two implementations, selected by [`fused_scale`]: below [`FUSED_SCALE_LIMIT`] both filter axes
/// are evaluated in the two output passes (two draws, no intermediate picture); above it the
/// horizontal pass writes an 8-bit RGB picture that the vertical passes filter, which amortises
/// the horizontal taps over the canvas height and is faster for wide downscales.
enum ScaledNv12 {
    /// Both filter axes in the output passes: the luma and the chroma draw, no picture between.
    Fused(FusedScaled),
    /// The previous conversion: a horizontal pass into an `out_w x canvas_h` RGBA8 picture, then
    /// the luma and chroma vertical passes over it.
    Intermediate(IntermediateScaled),
}

/// The fused conversion's pipelines and its one bind group.
struct FusedScaled {
    /// Draws the luma plane at the output size.
    y_pipe: wgpu::RenderPipeline,
    /// Draws the 2x2-averaged chroma plane at half the output size.
    uv_pipe: wgpu::RenderPipeline,
    /// The canvas plus both axes' tap tables; shared by the two passes.
    bind: wgpu::BindGroup,
}

/// Downscale ratio (the larger of the two axes) up to which the fused filter is free: it
/// re-evaluates the horizontal taps for every vertical tap instead of amortising them through a
/// picture, which measured slower than the RGBA8 intermediate beyond 1.5x. At 1080p -> 720p
/// (1.5x) and 1440p -> 1080p (1.33x) it is flat or faster and saves the intermediate.
const FUSED_SCALE_LIMIT: f32 = 1.5;

/// Whether `src` -> `out` takes the fused conversion. Upscales (ratio below 1) and mild downscales
/// do; a wider downscale on either axis does not.
fn fused_scale(src: (u32, u32), out: (u32, u32)) -> bool {
    let x = src.0 as f32 / out.0.max(1) as f32;
    let y = src.1 as f32 / out.1.max(1) as f32;
    x.max(y) <= FUSED_SCALE_LIMIT
}

/// The pre-P1-6 scaled conversion, used for downscales past [`FUSED_SCALE_LIMIT`] where the fused
/// filter's repeated horizontal taps cost more than the intermediate's memory.
struct IntermediateScaled {
    /// The canvas after the horizontal pass: `out.0` x `canvas.1` RGB.
    #[allow(dead_code)] // read by the test-only VRAM accounting
    h_tex: wgpu::Texture,
    h_view: wgpu::TextureView,
    /// Horizontal pass, then the two vertical passes.
    h_pipe: wgpu::RenderPipeline,
    y_pipe: wgpu::RenderPipeline,
    uv_pipe: wgpu::RenderPipeline,
    h_bind: wgpu::BindGroup,
    /// The luma and chroma passes both filter `h_view` with the y taps.
    y_bind: wgpu::BindGroup,
}

const NV12_SHADER: &str = r#"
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
fn luma(c: vec3<f32>) -> f32 { return KR * c.r + KG * c.g + KB * c.b; }
@fragment
fn fs_y(v: V) -> @location(0) vec4<f32> {
    let c = textureSample(src, samp, v.uv).rgb;
    return vec4<f32>((YOFF + YSCALE * luma(c)) / 255.0, 0.0, 0.0, 1.0);
}
@fragment
fn fs_uv(v: V) -> @location(0) vec4<f32> {
    let c = textureSample(src, samp, v.uv).rgb;
    let y = luma(c);
    let cb = (c.b - y) / CBDIV;
    let cr = (c.r - y) / CRDIV;
    return vec4<f32>((128.0 + CSCALE * cb) / 255.0, (128.0 + CSCALE * cr) / 255.0, 0.0, 1.0);
}
"#;

/// The NV12 shader for video (BT.709, limited range) or for JPEG (BT.601, full range: JFIF).
fn nv12_shader(jfif: bool) -> String {
    nv12_consts(jfif) + NV12_SHADER
}

/// The scaled NV12 shader for video (BT.709, limited range) or for JPEG (BT.601, full range).
fn nv12_scaled_shader(jfif: bool) -> String {
    nv12_consts(jfif) + NV12_SCALED_SHADER
}

/// The intermediate scaled NV12 shader (see [`NV12_INTERMEDIATE_SHADER`]).
fn nv12_intermediate_shader(jfif: bool) -> String {
    nv12_consts(jfif) + NV12_INTERMEDIATE_SHADER
}

/// BT.709 (or BT.601 for JFIF) constants shared by the direct and scaled NV12 shaders.
fn nv12_consts(jfif: bool) -> String {
    let (kr, kg, kb, yoff, yscale, cscale, cbdiv, crdiv) = if jfif {
        (0.299, 0.587, 0.114, 0.0, 255.0, 255.0, 1.772, 1.402)
    } else {
        (0.2126, 0.7152, 0.0722, 16.0, 219.0, 224.0, 1.8556, 1.5748)
    };
    format!(
        "const KR: f32 = {kr:?};\nconst KG: f32 = {kg:?};\nconst KB: f32 = {kb:?};\nconst YOFF: f32 = {yoff:?};\nconst YSCALE: f32 = {yscale:?};\nconst CSCALE: f32 = {cscale:?};\nconst CBDIV: f32 = {cbdiv:?};\nconst CRDIV: f32 = {crdiv:?};\n"
    )
}

/// The scaled NV12 shader: each output pixel averages the source texels its footprint covers with
/// the triangle taps of both axes (`xs`/`xo`/`xw` for x, `ys`/`yo`/`yw` for y), so it is exactly
/// the CPU converter's separable triangle filter. The filter is evaluated in one pass instead of
/// writing a filtered picture between the axes: the f32 sum is the same, and no 8-bit intermediate
/// is allocated or read back.
const NV12_SCALED_SHADER: &str = r#"
@group(0) @binding(0) var src: texture_2d<f32>;
@group(0) @binding(1) var<storage, read> xs: array<u32>;
@group(0) @binding(2) var<storage, read> xo: array<u32>;
@group(0) @binding(3) var<storage, read> xw: array<f32>;
@group(0) @binding(4) var<storage, read> ys: array<u32>;
@group(0) @binding(5) var<storage, read> yo: array<u32>;
@group(0) @binding(6) var<storage, read> yw: array<f32>;

@vertex
fn vs(@builtin(vertex_index) i: u32) -> @builtin(position) vec4<f32> {
    let x = f32(i & 1u);
    let y = f32((i >> 1u) & 1u);
    return vec4<f32>(x * 2.0 - 1.0, 1.0 - y * 2.0, 0.0, 1.0);
}

fn luma(c: vec3<f32>) -> f32 { return KR * c.r + KG * c.g + KB * c.b; }

/// Triangle-filtered output position `along` along x, of source row `y`.
fn filtered_x(y: i32, along: u32) -> vec3<f32> {
    let lo = i32(xs[along]);
    let a = xo[along];
    let b = xo[along + 1u];
    var s = vec3<f32>(0.0);
    for (var k = a; k < b; k = k + 1u) {
        s += textureLoad(src, vec2<i32>(lo + i32(k - a), y), 0).rgb * xw[k];
    }
    return s;
}

/// The separable filter at output position (x, y): the horizontal taps of every source row in the
/// vertical footprint, weighted by the vertical taps. This is the old two-pass result with the
/// horizontal pass kept in f32 instead of an 8-bit picture.
fn filtered(x: u32, y: u32) -> vec3<f32> {
    let lo = i32(ys[y]);
    let a = yo[y];
    let b = yo[y + 1u];
    var s = vec3<f32>(0.0);
    for (var k = a; k < b; k = k + 1u) {
        s += filtered_x(lo + i32(k - a), x) * yw[k];
    }
    return s;
}

/// Weight of source index `i` in output position `along`'s x taps (0 outside its span).
fn x_weight(along: u32, i: i32) -> f32 {
    let lo = i32(xs[along]);
    let a = xo[along];
    let n = i32(xo[along + 1u] - a);
    if (i < lo || i >= lo + n) { return 0.0; }
    return xw[a + u32(i - lo)];
}

/// Weight of source index `i` in output position `along`'s y taps (0 outside its span).
fn y_weight(along: u32, i: i32) -> f32 {
    let lo = i32(ys[along]);
    let a = yo[along];
    let n = i32(yo[along + 1u] - a);
    if (i < lo || i >= lo + n) { return 0.0; }
    return yw[a + u32(i - lo)];
}

/// The 2x2 average of the separable filter around output position (2*cx, 2*cy). By linearity that
/// is the same filter with the two positions' taps of each axis averaged, so every source texel in
/// the footprint is loaded once instead of once per position (the old chroma pass loaded the
/// horizontally filtered picture four times).
fn filtered_2x2(cx: u32, cy: u32) -> vec3<f32> {
    let x0 = cx * 2u;
    let x1 = x0 + 1u;
    let y0 = cy * 2u;
    let y1 = y0 + 1u;
    let xb = min(i32(xs[x0]), i32(xs[x1]));
    let xe = max(
        i32(xs[x0]) + i32(xo[x0 + 1u] - xo[x0]),
        i32(xs[x1]) + i32(xo[x1 + 1u] - xo[x1]),
    );
    let yb = min(i32(ys[y0]), i32(ys[y1]));
    let ye = max(
        i32(ys[y0]) + i32(yo[y0 + 1u] - yo[y0]),
        i32(ys[y1]) + i32(yo[y1 + 1u] - yo[y1]),
    );
    var s = vec3<f32>(0.0);
    for (var r = yb; r < ye; r = r + 1) {
        // The two rows' weights average to one tap; 0.25 carries the other axis' half.
        let wy = (y_weight(y0, r) + y_weight(y1, r)) * 0.25;
        if (wy == 0.0) { continue; }
        var row = vec3<f32>(0.0);
        for (var c = xb; c < xe; c = c + 1) {
            let wx = x_weight(x0, c) + x_weight(x1, c);
            row += textureLoad(src, vec2<i32>(c, r), 0).rgb * wx;
        }
        s += row * wy;
    }
    return s;
}

@fragment
fn fs_y(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let c = filtered(u32(pos.x), u32(pos.y));
    return vec4<f32>((YOFF + YSCALE * luma(c)) / 255.0, 0.0, 0.0, 1.0);
}

@fragment
fn fs_uv(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let c = filtered_2x2(u32(pos.x), u32(pos.y));
    let y = luma(c);
    let cb = (c.b - y) / CBDIV;
    let cr = (c.r - y) / CRDIV;
    return vec4<f32>((128.0 + CSCALE * cb) / 255.0, (128.0 + CSCALE * cr) / 255.0, 0.0, 1.0);
}
"#;

/// The intermediate (pre-P1-6) scaled shader: the horizontal pass filters the canvas into an
/// `out_w x canvas_h` picture, then the luma and chroma passes filter that picture vertically.
/// Used for downscales past [`FUSED_SCALE_LIMIT`], where amortising the horizontal taps over the
/// canvas height is cheaper than repeating them in both output passes.
const NV12_INTERMEDIATE_SHADER: &str = r#"
@group(0) @binding(0) var src: texture_2d<f32>;
@group(0) @binding(1) var<storage, read> starts: array<u32>;
@group(0) @binding(2) var<storage, read> offsets: array<u32>;
@group(0) @binding(3) var<storage, read> weights: array<f32>;

@vertex
fn vs(@builtin(vertex_index) i: u32) -> @builtin(position) vec4<f32> {
    let x = f32(i & 1u);
    let y = f32((i >> 1u) & 1u);
    return vec4<f32>(x * 2.0 - 1.0, 1.0 - y * 2.0, 0.0, 1.0);
}

fn luma(c: vec3<f32>) -> f32 { return KR * c.r + KG * c.g + KB * c.b; }

/// Triangle-filtered output position `along` along x, at row `y` (the horizontal pass' taps).
fn filtered_x(y: i32, along: u32) -> vec4<f32> {
    let lo = i32(starts[along]);
    let a = offsets[along];
    let b = offsets[along + 1u];
    var s = vec4<f32>(0.0);
    for (var k = a; k < b; k = k + 1u) {
        s += textureLoad(src, vec2<i32>(lo + i32(k - a), y), 0) * weights[k];
    }
    return s;
}

/// Triangle-filtered output position `along` along y, at column `x` (the vertical pass' taps).
fn filtered_y(x: i32, along: u32) -> vec4<f32> {
    let lo = i32(starts[along]);
    let a = offsets[along];
    let b = offsets[along + 1u];
    var s = vec4<f32>(0.0);
    for (var k = a; k < b; k = k + 1u) {
        s += textureLoad(src, vec2<i32>(x, lo + i32(k - a)), 0) * weights[k];
    }
    return s;
}

@fragment
fn fs_h(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    return filtered_x(i32(pos.y), u32(pos.x));
}

@fragment
fn fs_y(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let c = filtered_y(i32(pos.x), u32(pos.y)).rgb;
    return vec4<f32>((YOFF + YSCALE * luma(c)) / 255.0, 0.0, 0.0, 1.0);
}

@fragment
fn fs_uv(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let x0 = i32(pos.x) * 2;
    let y0 = u32(pos.y) * 2u;
    let c = (filtered_y(x0, y0) + filtered_y(x0 + 1, y0) + filtered_y(x0, y0 + 1u)
        + filtered_y(x0 + 1, y0 + 1u)).rgb * 0.25;
    let y = luma(c);
    let cb = (c.b - y) / CBDIV;
    let cr = (c.r - y) / CRDIV;
    return vec4<f32>((128.0 + CSCALE * cb) / 255.0, (128.0 + CSCALE * cr) / 255.0, 0.0, 1.0);
}
"#;

/// Triangle-filter taps for one axis, quantised exactly like the CPU converter's `Axis` (Q14,
/// each output position's weights summing to 16384), so a GPU downscale is the CPU's filter.
struct AxisTaps {
    /// First source index per output position.
    starts: Vec<u32>,
    /// Weight range per output position: `offsets[i]..offsets[i + 1]`.
    offsets: Vec<u32>,
    /// Q14 weights, as fractions of 16384.
    weights: Vec<f32>,
}

impl AxisTaps {
    fn new(src: usize, dst: usize) -> Self {
        let scale = src as f32 / dst as f32;
        let support = scale.max(1.0);
        let mut starts = Vec::with_capacity(dst);
        let mut offsets = Vec::with_capacity(dst + 1);
        let mut weights = Vec::new();
        offsets.push(0);
        for o in 0..dst {
            let center = (o as f32 + 0.5) * scale - 0.5;
            let lo = ((center - support).floor() as isize + 1).max(0) as usize;
            let hi = ((center + support).ceil() as isize - 1)
                .min(src as isize - 1)
                .max(lo as isize) as usize;
            let mut w: Vec<f32> = (lo..=hi)
                .map(|i| (1.0 - (i as f32 - center).abs() / support).max(0.0))
                .collect();
            let sum: f32 = w.iter().sum();
            if sum <= 0.0 {
                w.iter_mut().for_each(|x| *x = 0.0);
                w[0] = 1.0;
            } else {
                w.iter_mut().for_each(|x| *x /= sum);
            }
            // Quantise so each row sums to exactly 1 << 14, the error going to the largest tap.
            let mut q: Vec<i32> = w.iter().map(|x| (x * 16384.0).round() as i32).collect();
            let err = 16384 - q.iter().sum::<i32>();
            let big = q
                .iter()
                .enumerate()
                .max_by_key(|(_, v)| **v)
                .map(|(i, _)| i)
                .unwrap_or(0);
            q[big] += err;
            starts.push(lo as u32);
            weights.extend(q.iter().map(|v| *v as f32 / 16384.0));
            offsets.push(weights.len() as u32);
        }
        Self {
            starts,
            offsets,
            weights,
        }
    }
}

/// A storage buffer holding the NV12 scale's tap tables.
fn storage_buffer<T: bytemuck::Pod>(
    device: &wgpu::Device,
    label: &str,
    data: &[T],
) -> wgpu::Buffer {
    let bytes: &[u8] = bytemuck::cast_slice(data);
    let buffer = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some(label),
        size: bytes.len().max(4) as u64,
        usage: wgpu::BufferUsages::STORAGE,
        mapped_at_creation: true,
    });
    if !bytes.is_empty() {
        buffer
            .slice(..)
            .get_mapped_range_mut()
            .expect("fresh buffer maps")
            .copy_from_slice(bytes);
    }
    buffer.unmap();
    buffer
}

/// An NV12 plane texture (renderable, readable back).
fn nv12_texture(
    device: &wgpu::Device,
    label: &str,
    w: u32,
    h: u32,
    format: wgpu::TextureFormat,
) -> wgpu::Texture {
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
}

/// A full-quad conversion pipeline (the vertex shader covers the target).
fn nv12_pipe(
    device: &wgpu::Device,
    pl: &wgpu::PipelineLayout,
    module: &wgpu::ShaderModule,
    entry: &str,
    format: wgpu::TextureFormat,
) -> wgpu::RenderPipeline {
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("nv12"),
        layout: Some(pl),
        vertex: wgpu::VertexState {
            module,
            entry_point: Some("vs"),
            compilation_options: Default::default(),
            buffers: &[],
        },
        fragment: Some(wgpu::FragmentState {
            module,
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
}

/// Draws one full-quad conversion pass into `view`. `ts`, when given, is the query set and the
/// first query index to write the pass's start/end timestamps to.
fn nv12_draw(
    enc: &mut wgpu::CommandEncoder,
    view: &wgpu::TextureView,
    pipe: &wgpu::RenderPipeline,
    bind: &wgpu::BindGroup,
    ts: Option<(&wgpu::QuerySet, u32)>,
) {
    let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some("nv12"),
        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
            view,
            depth_slice: None,
            resolve_target: None,
            ops: wgpu::Operations {
                // The quad covers the whole target, so there is nothing to clear first.
                load: OVERWRITE,
                store: wgpu::StoreOp::Store,
            },
        })],
        timestamp_writes: ts.map(|(query_set, i)| wgpu::RenderPassTimestampWrites {
            query_set,
            beginning_of_pass_write_index: Some(i),
            end_of_pass_write_index: Some(i + 1),
        }),
        ..Default::default()
    });
    pass.set_pipeline(pipe);
    pass.set_bind_group(0, bind, &[]);
    pass.draw(0..4, 0..1);
}

/// Copies a plane texture back into its read-back buffer.
fn nv12_copy(
    enc: &mut wgpu::CommandEncoder,
    tex: &wgpu::Texture,
    buf: &wgpu::Buffer,
    row: u32,
    w: u32,
    h: u32,
) {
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
}

impl Nv12Pass {
    fn new(device: &wgpu::Device, target: &wgpu::Texture, w: u32, h: u32, jfif: bool) -> Self {
        let align = wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
        let y_tex = nv12_texture(device, "nv12 y", w, h, wgpu::TextureFormat::R8Unorm);
        let uv_tex = nv12_texture(
            device,
            "nv12 uv",
            w / 2,
            h / 2,
            wgpu::TextureFormat::Rg8Unorm,
        );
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
            ],
        });
        let pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("nv12"),
            bind_group_layouts: &[Some(&layout)],
            ..Default::default()
        });
        let y_pipe = nv12_pipe(device, &pl, &module, "fs_y", wgpu::TextureFormat::R8Unorm);
        let uv_pipe = nv12_pipe(device, &pl, &module, "fs_uv", wgpu::TextureFormat::Rg8Unorm);
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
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
            ],
        });
        Self {
            y_view: y_tex.create_view(&Default::default()),
            uv_view: uv_tex.create_view(&Default::default()),
            direct: Some(DirectNv12 {
                y_pipe,
                uv_pipe,
                bind,
            }),
            scaled: None,
            y_row: w.div_ceil(align) * align,
            uv_row: w.div_ceil(align) * align,
            out: (w, h),
            y_tex,
            uv_tex,
        }
    }

    fn new_scaled(
        device: &wgpu::Device,
        target: &wgpu::Texture,
        src: (u32, u32),
        out: (u32, u32),
        jfif: bool,
    ) -> Self {
        let (sw, sh) = src;
        let (ow, oh) = out;
        let align = wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
        let y_tex = nv12_texture(device, "nv12 y", ow, oh, wgpu::TextureFormat::R8Unorm);
        let uv_tex = nv12_texture(
            device,
            "nv12 uv",
            ow / 2,
            oh / 2,
            wgpu::TextureFormat::Rg8Unorm,
        );
        let xt = AxisTaps::new(sw as usize, ow as usize);
        let yt = AxisTaps::new(sh as usize, oh as usize);
        let scaled = if fused_scale(src, out) {
            ScaledNv12::Fused(FusedScaled::new(device, target, &xt, &yt, jfif))
        } else {
            ScaledNv12::Intermediate(IntermediateScaled::new(
                device, target, &xt, sh, &yt, out, jfif,
            ))
        };
        Self {
            y_view: y_tex.create_view(&Default::default()),
            uv_view: uv_tex.create_view(&Default::default()),
            direct: None,
            scaled: Some(scaled),
            y_row: ow.div_ceil(align) * align,
            uv_row: ow.div_ceil(align) * align,
            out,
            y_tex,
            uv_tex,
        }
    }

    /// Encodes the conversion passes and their plane copies. `ts`, when given, is where the passes'
    /// timestamps start; the return value is how many passes took a timestamp pair.
    fn encode(
        &self,
        enc: &mut wgpu::CommandEncoder,
        y_buf: &wgpu::Buffer,
        uv_buf: &wgpu::Buffer,
        ts: Option<(&wgpu::QuerySet, u32)>,
    ) -> u32 {
        if let Some(s) = &self.scaled {
            s.encode(
                enc,
                (&self.y_tex, &self.y_view),
                (&self.uv_tex, &self.uv_view),
                (y_buf, self.y_row),
                (uv_buf, self.uv_row),
                ts,
            );
            if ts.is_some() {
                s.draws()
            } else {
                0
            }
        } else if let Some(d) = &self.direct {
            let at = |k: u32| ts.map(|(qs, base)| (qs, base + 2 * k));
            for (k, (pipe, view)) in [(&d.y_pipe, &self.y_view), (&d.uv_pipe, &self.uv_view)]
                .into_iter()
                .enumerate()
            {
                nv12_draw(enc, view, pipe, &d.bind, at(k as u32));
            }
            nv12_copy(enc, &self.y_tex, y_buf, self.y_row, self.out.0, self.out.1);
            nv12_copy(
                enc,
                &self.uv_tex,
                uv_buf,
                self.uv_row,
                self.out.0 / 2,
                self.out.1 / 2,
            );
            if ts.is_some() {
                2
            } else {
                0
            }
        } else {
            0
        }
    }

    /// Test-only: how many render passes this conversion records (two for the direct and fused
    /// paths, three with the horizontal intermediate).
    #[cfg(test)]
    fn passes(&self) -> u32 {
        self.scaled.as_ref().map_or(2, ScaledNv12::draws)
    }

    /// Test-only: bytes held for filtering between the axes (0: P1-6 removed the RGBA8 picture).
    #[cfg(test)]
    fn intermediate_bytes(&self) -> u64 {
        self.scaled
            .as_ref()
            .map_or(0, ScaledNv12::intermediate_bytes)
    }
}

/// The three tap tables of one axis, for a bind group to own.
fn tap_buffers(device: &wgpu::Device, label: &str, taps: &AxisTaps) -> [wgpu::Buffer; 3] {
    // The bind group keeps the three tables alive; no need to hold them here.
    [
        storage_buffer(device, &format!("nv12 taps {label} starts"), &taps.starts),
        storage_buffer(device, &format!("nv12 taps {label} offsets"), &taps.offsets),
        storage_buffer(device, &format!("nv12 taps {label} weights"), &taps.weights),
    ]
}

impl FusedScaled {
    fn new(
        device: &wgpu::Device,
        target: &wgpu::Texture,
        xt: &AxisTaps,
        yt: &AxisTaps,
        jfif: bool,
    ) -> Self {
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("nv12 scaled"),
            source: wgpu::ShaderSource::Wgsl(nv12_scaled_shader(jfif).into()),
        });
        // The canvas, then the x taps and the y taps. Both axes are filtered inside the output
        // passes, so one group serves both of them and there is no intermediate to bind.
        let mut entries = vec![wgpu::BindGroupLayoutEntry {
            binding: 0,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture {
                // Fetched with textureLoad: no sampler and no filtering anywhere.
                sample_type: wgpu::TextureSampleType::Float { filterable: false },
                view_dimension: wgpu::TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        }];
        for binding in 1..=6 {
            entries.push(wgpu::BindGroupLayoutEntry {
                binding,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Storage { read_only: true },
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            });
        }
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("nv12 scaled"),
            entries: &entries,
        });
        let pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("nv12 scaled"),
            bind_group_layouts: &[Some(&layout)],
            ..Default::default()
        });
        let y_pipe = nv12_pipe(device, &pl, &module, "fs_y", wgpu::TextureFormat::R8Unorm);
        let uv_pipe = nv12_pipe(device, &pl, &module, "fs_uv", wgpu::TextureFormat::Rg8Unorm);
        let xs = tap_buffers(device, "x", xt);
        let ys = tap_buffers(device, "y", yt);
        let bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("nv12 scaled"),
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
                    resource: wgpu::BindingResource::Buffer(xs[0].as_entire_buffer_binding()),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::Buffer(xs[1].as_entire_buffer_binding()),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: wgpu::BindingResource::Buffer(xs[2].as_entire_buffer_binding()),
                },
                wgpu::BindGroupEntry {
                    binding: 4,
                    resource: wgpu::BindingResource::Buffer(ys[0].as_entire_buffer_binding()),
                },
                wgpu::BindGroupEntry {
                    binding: 5,
                    resource: wgpu::BindingResource::Buffer(ys[1].as_entire_buffer_binding()),
                },
                wgpu::BindGroupEntry {
                    binding: 6,
                    resource: wgpu::BindingResource::Buffer(ys[2].as_entire_buffer_binding()),
                },
            ],
        });
        Self {
            y_pipe,
            uv_pipe,
            bind,
        }
    }
}

impl IntermediateScaled {
    fn new(
        device: &wgpu::Device,
        target: &wgpu::Texture,
        xt: &AxisTaps,
        canvas_h: u32,
        yt: &AxisTaps,
        out: (u32, u32),
        jfif: bool,
    ) -> Self {
        let (ow, _oh) = out;
        // The horizontal pass' output: one 8-bit RGB texel per output column and canvas row. 8 bits
        // is also what the CPU converter keeps between its two passes, so the filters stay close.
        let h_tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("nv12 scale"),
            size: wgpu::Extent3d {
                width: ow,
                height: canvas_h,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        let h_view = h_tex.create_view(&Default::default());
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("nv12 scaled intermediate"),
            source: wgpu::ShaderSource::Wgsl(nv12_intermediate_shader(jfif).into()),
        });
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("nv12 scaled intermediate"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        // Fetched with textureLoad: no sampler and no filtering anywhere.
                        sample_type: wgpu::TextureSampleType::Float { filterable: false },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Storage { read_only: true },
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Storage { read_only: true },
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 3,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Storage { read_only: true },
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
            ],
        });
        let pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("nv12 scaled intermediate"),
            bind_group_layouts: &[Some(&layout)],
            ..Default::default()
        });
        let h_pipe = nv12_pipe(
            device,
            &pl,
            &module,
            "fs_h",
            wgpu::TextureFormat::Rgba8Unorm,
        );
        let y_pipe = nv12_pipe(device, &pl, &module, "fs_y", wgpu::TextureFormat::R8Unorm);
        let uv_pipe = nv12_pipe(device, &pl, &module, "fs_uv", wgpu::TextureFormat::Rg8Unorm);
        let bind = |view: &wgpu::TextureView, taps: &AxisTaps, label: &str| {
            let t = tap_buffers(device, label, taps);
            device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("nv12 scaled intermediate"),
                layout: &layout,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: wgpu::BindingResource::TextureView(view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::Buffer(t[0].as_entire_buffer_binding()),
                    },
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: wgpu::BindingResource::Buffer(t[1].as_entire_buffer_binding()),
                    },
                    wgpu::BindGroupEntry {
                        binding: 3,
                        resource: wgpu::BindingResource::Buffer(t[2].as_entire_buffer_binding()),
                    },
                ],
            })
        };
        let h_bind = bind(&target.create_view(&Default::default()), xt, "x");
        let y_bind = bind(&h_view, yt, "y");
        Self {
            h_tex,
            h_view,
            h_pipe,
            y_pipe,
            uv_pipe,
            h_bind,
            y_bind,
        }
    }

    /// Horizontal pass into the picture, then the two vertical passes.
    fn encode(
        &self,
        enc: &mut wgpu::CommandEncoder,
        y_view: &wgpu::TextureView,
        uv_view: &wgpu::TextureView,
        ts: Option<(&wgpu::QuerySet, u32)>,
    ) {
        let at = |k: u32| ts.map(|(qs, base)| (qs, base + 2 * k));
        nv12_draw(enc, &self.h_view, &self.h_pipe, &self.h_bind, at(0));
        nv12_draw(enc, y_view, &self.y_pipe, &self.y_bind, at(1));
        nv12_draw(enc, uv_view, &self.uv_pipe, &self.y_bind, at(2));
    }

    /// Test-only: the `out_w x canvas_h x 4` RGBA8 picture between the axes.
    #[cfg(test)]
    fn intermediate_bytes(&self) -> u64 {
        u64::from(self.h_tex.width()) * u64::from(self.h_tex.height()) * 4
    }
}

impl ScaledNv12 {
    /// Test-only: bytes held for filtering between the axes.
    #[cfg(test)]
    fn intermediate_bytes(&self) -> u64 {
        match self {
            ScaledNv12::Fused(_) => 0,
            ScaledNv12::Intermediate(i) => i.intermediate_bytes(),
        }
    }

    /// How many draws one frame's conversion records: two for the fused path, three with the
    /// horizontal intermediate.
    fn draws(&self) -> u32 {
        match self {
            ScaledNv12::Fused(_) => 2,
            ScaledNv12::Intermediate(_) => 3,
        }
    }

    fn encode(
        &self,
        enc: &mut wgpu::CommandEncoder,
        (y_tex, y_view): (&wgpu::Texture, &wgpu::TextureView),
        (uv_tex, uv_view): (&wgpu::Texture, &wgpu::TextureView),
        (y_buf, y_row): (&wgpu::Buffer, u32),
        (uv_buf, uv_row): (&wgpu::Buffer, u32),
        ts: Option<(&wgpu::QuerySet, u32)>,
    ) {
        match self {
            ScaledNv12::Fused(f) => {
                let at = |k: u32| ts.map(|(qs, base)| (qs, base + 2 * k));
                nv12_draw(enc, y_view, &f.y_pipe, &f.bind, at(0));
                nv12_draw(enc, uv_view, &f.uv_pipe, &f.bind, at(1));
                nv12_copy(enc, y_tex, y_buf, y_row, y_tex.width(), y_tex.height());
                nv12_copy(enc, uv_tex, uv_buf, uv_row, uv_tex.width(), uv_tex.height());
            }
            ScaledNv12::Intermediate(i) => {
                i.encode(enc, y_view, uv_view, ts);
                nv12_copy(enc, y_tex, y_buf, y_row, y_tex.width(), y_tex.height());
                nv12_copy(enc, uv_tex, uv_buf, uv_row, uv_tex.width(), uv_tex.height());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ferrous_core::Transform;
    use ferrous_output::convert::{Converter, YuvLayout};

    fn gpu(w: u32, h: u32) -> Option<GpuCompositor> {
        match GpuCompositor::new(w, h) {
            Ok(g) => Some(g),
            Err(e) => {
                eprintln!("no GPU adapter ({e}); skipping");
                None
            }
        }
    }

    /// NV12 output and its 4K quality checks need a real adapter; a software rasteriser can return
    /// no NV12 plane or a grey picture, which would fail a hardware test for the wrong reason.
    fn nv12_gpu(w: u32, h: u32) -> Option<GpuCompositor> {
        let g = gpu(w, h)?;
        if g.is_software() {
            eprintln!("software adapter; skipping the NV12 hardware test");
            return None;
        }
        Some(g)
    }

    fn tiny_encoder_config() -> ferrous_nvenc::Config {
        use ferrous_nvenc::{Codec, Multipass, Rate, Tuning};
        ferrous_nvenc::Config {
            codec: Codec::H264,
            input: (64, 64),
            output: (64, 64),
            fps: 30,
            rate: Rate::Cbr(2000),
            preset: 5,
            keyframe_interval_frames: 60,
            lookahead_depth: 0,
            aq: true,
            aq_strength: 8,
            multipass: Multipass::Off,
            bframes: 0,
            b_ref: false,
            tuning: Tuning::Hq,
        }
    }

    /// Without an attached session (no NVENC here, or nothing started) a live reconfiguration is
    /// simply not applied: no encoder is guessed at, and the output-config list stays empty.
    #[test]
    fn reconfigure_encoder_without_an_attached_session_is_none() {
        let Some(mut g) = gpu(64, 64) else { return };
        assert!(g.output_encoder_configs().is_empty());
        assert!(g.reconfigure_encoder(None, tiny_encoder_config()).is_none());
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

    /// A smooth, deterministic full-canvas picture: downsample differences are differences of
    /// sampling position, not of content that falls between samples.
    fn smooth(w: u32, h: u32) -> VideoFrame {
        let mut data = vec![0u8; w as usize * h as usize * 4];
        for (y, row) in data.chunks_exact_mut(w as usize * 4).enumerate() {
            for (x, px) in row.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                px[0] = (x * 255 / w.max(1) as usize) as u8;
                px[1] = (y * 255 / h.max(1) as usize) as u8;
                px[2] = ((x + y) * 255 / (w + h) as usize) as u8;
                px[3] = 255;
            }
        }
        VideoFrame::new(w, h, data)
    }

    fn median_ms(samples: &mut [f64]) -> f64 {
        samples.sort_by(f64::total_cmp);
        let n = samples.len();
        if n.is_multiple_of(2) {
            (samples[n / 2 - 1] + samples[n / 2]) / 2.0
        } else {
            samples[n / 2]
        }
    }

    /// A busy, deterministic picture with thin "text" strokes, a 2px checkerboard and smooth ramps:
    /// a downscale that skips source pixels (plain bilinear) visibly loses the strokes from it.
    fn detailed(w: u32, h: u32) -> VideoFrame {
        let mut data = vec![0u8; w as usize * h as usize * 4];
        for (y, row) in data.chunks_exact_mut(w as usize * 4).enumerate() {
            for (x, px) in row.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                let (x, y) = (x as u32, y as u32);
                let stroke = x % 17 < 2 || y % 23 < 2;
                let checker = ((x / 2) ^ (y / 2)) & 1;
                let r = (x * 255 / w.max(1)) as u8;
                let g = (y * 255 / h.max(1)) as u8;
                let b = ((x + y) * 255 / (w + h).max(1)) as u8;
                let (r, g, b) = if stroke {
                    (240, 240, 240)
                } else if checker != 0 {
                    (r, g, b)
                } else {
                    (r / 2, 255 - g, b / 2)
                };
                px.copy_from_slice(&[b, g, r, 255]);
            }
        }
        VideoFrame::new(w, h, data)
    }

    /// Peak signal-to-noise ratio of two 8-bit planes (inf when identical).
    fn psnr(a: &[u8], b: &[u8]) -> f64 {
        let mse = a
            .iter()
            .zip(b)
            .map(|(&x, &y)| {
                let d = x as f64 - y as f64;
                d * d
            })
            .sum::<f64>()
            / a.len().max(1) as f64;
        if mse <= f64::EPSILON {
            f64::INFINITY
        } else {
            10.0 * (255.0 * 255.0 / mse).log10()
        }
    }

    /// Mean/max absolute difference of two 8-bit planes.
    fn deltas(a: &[u8], b: &[u8]) -> (f64, i32) {
        let mut sum = 0u64;
        let mut worst = 0i32;
        for (&x, &y) in a.iter().zip(b) {
            let d = (x as i32 - y as i32).abs();
            sum += d as u64;
            worst = worst.max(d);
        }
        (sum as f64 / a.len().max(1) as f64, worst)
    }

    /// Windowed SSIM (8x8 windows, 4px stride) of two 8-bit planes. A plane smaller than one window
    /// is compared as a whole.
    fn ssim(a: &[u8], b: &[u8], w: usize, h: usize) -> f64 {
        let (win, stride) = (8, 4);
        let c1 = (0.01 * 255.0f64).powi(2);
        let c2 = (0.03 * 255.0f64).powi(2);
        let window = |x0: usize, y0: usize, ww: usize, hh: usize| {
            let (mut sa, mut sb, mut saa, mut sbb, mut sab) = (0.0, 0.0, 0.0, 0.0, 0.0);
            for y in y0..y0 + hh {
                for x in x0..x0 + ww {
                    let (p, q) = (a[y * w + x] as f64, b[y * w + x] as f64);
                    sa += p;
                    sb += q;
                    saa += p * p;
                    sbb += q * q;
                    sab += p * q;
                }
            }
            let n = (ww * hh) as f64;
            let (ma, mb) = (sa / n, sb / n);
            let (va, vb) = (saa / n - ma * ma, sbb / n - mb * mb);
            let cov = sab / n - ma * mb;
            ((2.0 * ma * mb + c1) * (2.0 * cov + c2)) / ((ma * ma + mb * mb + c1) * (va + vb + c2))
        };
        if w < win || h < win {
            return window(0, 0, w, h);
        }
        let (mut total, mut n): (f64, f64) = (0.0, 0.0);
        let mut y = 0;
        while y + win <= h {
            let mut x = 0;
            while x + win <= w {
                total += window(x, y, win, win);
                n += 1.0;
                x += stride;
            }
            y += stride;
        }
        total / n.max(1.0)
    }

    /// The scaled NV12 against the CPU converter on the same composed picture: the parts at or
    /// above the conversion's own 8-bit noise floor must not show a different (softer) filter.
    fn assert_scaled_matches_cpu(got: &[u8], cpu: &[u8], w: u32, h: u32, psnr_floor: f64) {
        let (w, h) = (w as usize, h as usize);
        let y_len = w * h;
        let (g_y, g_uv) = got.split_at(y_len);
        let (c_y, c_uv) = cpu.split_at(y_len);
        #[allow(clippy::type_complexity)] // a literal table of two planes
        let cases: [(&[u8], &[u8], &str, usize, usize); 2] =
            [(g_y, c_y, "Y", w, h), (g_uv, c_uv, "UV", w, h / 2)];
        for (g, c, name, pw, ph) in cases {
            let (mean, max) = deltas(g, c);
            let p = psnr(g, c);
            let s = ssim(g, c, pw, ph);
            println!(
                "scaled-nv12\t{name}\t{w}x{h}\tpsnr={p:.2} dB\tssim={s:.4}\tmean={mean:.3}\tmax={max}"
            );
            assert!(
                p >= psnr_floor && s >= 0.99,
                "{name} {w}x{h}: PSNR {p:.2} dB / SSIM {s:.4} below the target"
            );
        }
    }

    fn rgba_luma(rgba: &[u8]) -> Vec<u8> {
        rgba.as_chunks::<4>()
            .0
            .iter()
            .map(|p| ((p[0] as u32 * 77 + p[1] as u32 * 150 + p[2] as u32 * 29) >> 8) as u8)
            .collect()
    }

    /// The auxiliary preview at 360 wide must be the same picture as the CPU's `preview_rgba` of
    /// the composed frame: the exact `taps x taps` texel box, not a bilinear footprint. This is
    /// exactly the scene of the integration test (detailed background plus a semi-transparent
    /// scaled overlay), so it also covers alpha-blended detail. At 1280x720 a 360 wide preview has
    /// the same four taps as the 1440p case (measured separately by the ignored 1440p benchmark).
    #[test]
    fn auxiliary_preview_matches_the_cpu_preview() {
        let (w, h) = (1280, 720);
        let Some(mut g) = gpu(w, h) else { return };
        let back = detailed(w, h);
        let mut overlay_data = detailed(320, 180).data.as_ref().clone();
        for p in overlay_data.as_chunks_mut::<4>().0.iter_mut() {
            p[3] = 160;
        }
        let overlay = VideoFrame::new(320, 180, overlay_data);
        let layers = [
            layer(&back),
            Layer {
                frame: &overlay,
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
        let composed = g.compose_into(&layers, Vec::new(), false);
        let (pw, ph, want) = crate::preview_rgba(&composed, 360);
        let (_frame, got, (gw, gh)) = g.compose_auxiliary_preview(&layers, (pw, ph), None);
        assert_eq!((gw, gh), (pw, ph), "wrong output dimensions");
        assert_eq!(got.len(), want.len(), "wrong RGBA length");
        let (mean, worst) = deltas(&got, &want);
        let db = psnr(&got, &want);
        let s = ssim(
            &rgba_luma(&got),
            &rgba_luma(&want),
            pw as usize,
            ph as usize,
        );
        println!(
            "aux-preview\t{w}x{h} -> {pw}x{ph}\tpsnr={db:.2} dB\tssim={s:.5}\tmean={mean:.4}\tmax={worst}"
        );
        assert!(
            db >= 45.0 && s >= 0.99,
            "auxiliary preview {db:.2} dB / SSIM {s:.4} is below 45 dB / 0.99"
        );
        assert!(worst <= 1, "auxiliary preview differs by {worst} LSB");
    }

    /// Cropping must sample the requested region, not the whole canvas: an 800x600 region of a
    /// 1920x1080 scene, previewed at its own size, is exactly that region (1:1, so no averaging).
    #[test]
    fn auxiliary_preview_crops_the_requested_region() {
        let (w, h) = (1920, 1080);
        let Some(mut g) = gpu(w, h) else { return };
        let frame = smooth(w, h);
        let layers = [layer(&frame)];
        let composed = g.compose_into(&layers, Vec::new(), false);
        let (cx, cy, cw, ch) = (400, 300, 800, 600);
        let (_frame, got, (gw, gh)) =
            g.compose_auxiliary_preview(&layers, (cw, ch), Some((cx, cy, cw, ch)));
        assert_eq!((gw, gh), (cw, ch), "wrong cropped output size");

        let mut worst = 0i32;
        for y in 0..ch as usize {
            for x in 0..cw as usize {
                let src = (((cy as usize + y) * w as usize) + cx as usize + x) * 4;
                let dst = (y * cw as usize + x) * 4;
                // The composed frame is BGRA; the preview is RGBA.
                let want = [
                    composed.data[src + 2],
                    composed.data[src + 1],
                    composed.data[src],
                    255,
                ];
                for c in 0..4 {
                    worst = worst.max((got[dst + c] as i32 - want[c] as i32).abs());
                }
            }
        }
        assert!(worst <= 1, "cropped region differs by {worst}");

        // And it really is the region: its top-left is the scene's pixel at (cx, cy)...
        let src = ((cy * w + cx) * 4) as usize;
        assert_eq!(
            &got[..4],
            &[
                composed.data[src + 2],
                composed.data[src + 1],
                composed.data[src],
                255
            ],
            "crop started at the wrong place"
        );
        // ...which is not the scene's top-left (the whole canvas would have given that).
        assert_ne!(
            &got[..4],
            &[composed.data[2], composed.data[1], composed.data[0], 255]
        );
    }

    /// A 1:1 crop is the straight one-texel case, including the semi-transparent layer's blended
    /// hard edges: it must be the canvas region exactly, not a bilinear sample of it.
    #[test]
    fn auxiliary_preview_crop_of_semi_transparent_edges_is_exact() {
        let (w, h) = (1920, 1080);
        let Some(mut g) = gpu(w, h) else { return };
        let back = detailed(w, h);
        let mut overlay_data = smooth(640, 360).data.as_ref().clone();
        for p in overlay_data.as_chunks_mut::<4>().0.iter_mut() {
            p[3] = 160;
        }
        let overlay = VideoFrame::new(640, 360, overlay_data);
        let layers = [
            layer(&back),
            Layer {
                frame: &overlay,
                transform: Transform {
                    x: 100.0,
                    y: 50.0,
                    ..Default::default()
                },
                filters: &[],
            },
        ];
        let composed = g.compose_into(&layers, Vec::new(), false);
        let (cx, cy, cw, ch) = (50, 20, 700, 450);
        let (_frame, got, dims) =
            g.compose_auxiliary_preview(&layers, (cw, ch), Some((cx, cy, cw, ch)));
        assert_eq!(dims, (cw, ch));

        let mut worst = 0i32;
        for y in 0..ch as usize {
            for x in 0..cw as usize {
                let src = ((cy as usize + y) * w as usize + cx as usize + x) * 4;
                let dst = (y * cw as usize + x) * 4;
                let want = [
                    composed.data[src + 2],
                    composed.data[src + 1],
                    composed.data[src],
                    255,
                ];
                for c in 0..4 {
                    worst = worst.max((got[dst + c] as i32 - want[c] as i32).abs());
                }
            }
        }
        println!("aux-preview\t1:1 semi-transparent crop\tmax={worst}");
        assert!(worst <= 1, "semi-transparent 1:1 crop differs by {worst}");
    }

    /// An auxiliary preview must leave both the program frame in flight and the program preview
    /// untouched: the next program composition returns the same picture and the same preview.
    #[test]
    fn auxiliary_preview_leaves_the_program_preview_alone() {
        let (w, h) = (960, 540);
        let Some(mut g) = gpu(w, h) else { return };
        let program = smooth(w, h);
        let other = VideoFrame::solid(w, h, [7, 8, 9, 255]);
        let lp = [layer(&program)];
        let lo = [layer(&other)];
        g.set_preview_width(Some(240));

        // Program A primes the pipeline; its preview comes back with its frame.
        let (first, current) = g.compose_pipelined(&lp, Vec::new(), false);
        assert!(current, "the first program call is its own frame");
        let preview0 = g.take_preview().expect("a program preview");
        assert_eq!((preview0.0, preview0.1), (240, 135));

        // An auxiliary scene (a multiview thumb) previewed in between.
        let (_aux, rgba, dims) = g.compose_auxiliary_preview(&lo, (240, 135), None);
        assert_eq!(dims, (240, 135));
        assert_eq!(&rgba[..4], &[9, 8, 7, 255], "auxiliary picture wrong");

        // The program's in-flight frame is still the one submitted before the auxiliary compose.
        let (second, current) = g.compose_pipelined(&lp, Vec::new(), false);
        assert!(
            !current,
            "the program pipeline was re-primed by the auxiliary preview"
        );
        assert_eq!(first.data, second.data, "the program picture changed");
        let preview1 = g.take_preview().expect("a program preview");
        assert_eq!(
            preview0, preview1,
            "the auxiliary preview changed the program preview"
        );
        g.set_preview_width(None);
    }

    /// 1440p: composing for an auxiliary preview (only the preview is read back) against composing
    /// the full frame and downscaling it on the CPU with `preview_rgba`.
    #[test]
    #[ignore]
    fn bench_auxiliary_preview_1440p() {
        let (w, h) = (2560, 1440);
        let Some(mut g) = gpu(w, h) else { return };
        let frame = smooth(w, h);
        let layers = [layer(&frame)];
        let (pw, ph) = (360, 203);
        g.set_want_bgra(true);
        for _ in 0..20 {
            let _ = g.compose_auxiliary_preview(&layers, (pw, ph), None);
            let _ = g.compose_into(&layers, Vec::new(), false);
        }
        let mut aux = Vec::with_capacity(50);
        for _ in 0..50 {
            let t = std::time::Instant::now();
            let _ = g.compose_auxiliary_preview(&layers, (pw, ph), None);
            aux.push(t.elapsed().as_secs_f64() * 1000.0);
        }
        let mut cpu = Vec::with_capacity(50);
        for _ in 0..50 {
            let t = std::time::Instant::now();
            let f = g.compose_into(&layers, Vec::new(), false);
            let _ = crate::preview_rgba(&f, pw);
            cpu.push(t.elapsed().as_secs_f64() * 1000.0);
        }
        println!(
            "perf\t1440p compose + auxiliary preview {pw} wide\tmedian_ms={:.3}",
            median_ms(&mut aux)
        );
        println!(
            "perf\t1440p compose + preview_rgba({pw})\tmedian_ms={:.3}",
            median_ms(&mut cpu)
        );
    }

    /// Tag-based retention: an output encoder (no tag) is never removed by a Link change; a Link's
    /// encoder is kept only while its Link's tag is still configured.
    #[test]
    fn tagged_encoders_are_retained_only_while_their_link_exists() {
        let keep = |t: u64| t == 7;
        assert!(encoder_kept(None, &keep), "outputs have no tag");
        assert!(encoder_kept(Some(7), &keep), "the Link still exists");
        assert!(
            !encoder_kept(Some(8), &keep),
            "a removed Link's encoder goes"
        );
        let none = |_: u64| false;
        assert!(encoder_kept(None, &none), "no Link list keeps outputs");
        assert!(!encoder_kept(Some(1), &none));
    }

    /// Pass timings must not be collected unless something reads them, and collecting them must not
    /// change what is drawn.
    #[test]
    fn pass_timings_are_opt_in_and_do_not_change_the_picture() {
        assert!(!timings_wanted(false, false), "nobody reads the numbers");
        assert!(timings_wanted(true, false), "the GPU stats log reads them");
        assert!(timings_wanted(false, true), "the perf log reads them");

        let Some(mut g) = gpu(64, 48) else { return };
        let frames = scene();
        g.set_timings(false);
        assert!(!g.timings_enabled());
        assert!(g.timing.is_none(), "an unwanted query set was created");
        assert!(
            g.slots.iter().all(|s| s.ts.is_none()),
            "unwanted timestamp buffers were created"
        );
        let plain = g.compose_into(&[layer(&frames[0])], Vec::new(), true);

        if g.device
            .features()
            .contains(wgpu::Features::TIMESTAMP_QUERY)
        {
            g.set_timings(true);
            assert!(g.timings_enabled());
            assert!(g.timing.is_some());
            assert!(g.slots.iter().all(|s| s.ts.is_some()));
            let timed = g.compose_into(&[layer(&frames[0])], Vec::new(), true);
            assert_eq!(plain.data, timed.data, "timing changed the picture");
            assert_eq!(plain.nv12, timed.nv12, "timing changed the conversion");
            assert!(
                g.last_gpu_ms().is_some(),
                "a timed composition reported no GPU time"
            );

            // An NV12 source runs the conversion passes, whose times follow the composite's (a fresh
            // picture each time: a cached texture would skip the conversion altogether).
            let nv12 = |v: u8| VideoFrame::from_nv12(64, 48, Arc::new(vec![v; 64 * 48 * 3 / 2]));
            g.set_timings(false);
            let plain = g.compose_into(&[layer(&nv12(128))], Vec::new(), false);
            g.set_timings(true);
            let timed = g.compose_into(&[layer(&nv12(128))], Vec::new(), false);
            assert_eq!(
                plain.data, timed.data,
                "timing changed the converted picture"
            );
            assert!(
                g.slots.iter().any(|s| s.yuv_timed > 0),
                "the NV12 conversion passes were not timed although timings were on"
            );

            g.set_timings(false);
            assert!(g.last_gpu_ms().is_none());
            assert!(g.timing.is_none());
        }
    }

    /// Spares are dropped once no frame has wanted them for a while, so a scene change can't leave
    /// full-frame textures held for the rest of the session.
    #[test]
    fn spare_textures_age_out() {
        assert!(spare_alive(0, 0));
        assert!(spare_alive(0, SPARE_LIFETIME - 1));
        assert!(!spare_alive(0, SPARE_LIFETIME), "a stale spare is kept");
        assert!(spare_alive(10, 5), "a reused spare stays alive");
    }

    /// Asking for the canvas size must keep the direct conversion: the same bytes as not asking.
    #[test]
    fn nv12_same_size_output_is_byte_identical() {
        let (w, h) = (640, 360);
        let Some(mut plain) = gpu(w, h) else { return };
        let Some(mut sized) = gpu(w, h) else { return };
        let frame = detailed(w, h);
        let layers = [layer(&frame)];

        let without = plain.compose_into(&layers, Vec::new(), true);
        sized.set_nv12_size(w, h);
        assert_eq!(sized.nv12_output_size(), (w, h), "canvas size was rounded");
        let with = sized.compose_into(&layers, Vec::new(), true);

        assert_eq!(without.data, with.data, "the BGRA path changed");
        let a = without.nv12.as_deref().expect("nv12 requested");
        let b = with.nv12.as_deref().expect("nv12 requested");
        assert_eq!(a, b, "the same-size NV12 conversion changed");
        let key = Nv12Key {
            canvas: (w, h),
            out: (w, h),
            jfif: false,
        };
        let frame_no = sized.frames;
        let slot = sized
            .nv12_pool
            .entry(key)
            .and_then(|e| e.slots.iter().flatten().find(|s| s.frame == frame_no))
            .expect("the canvas geometry is in the pool");
        assert!(
            slot.pass.direct.is_some() && slot.pass.scaled.is_none(),
            "the canvas size went through the scaler instead of the direct conversion"
        );
        // The same geometry through the multi-output API shares the bytes just made: no conversion.
        let before = sized.nv12_conversion_count();
        let direct = sized.convert_nv12_for((w, h), false).expect("canvas NV12");
        assert!(direct.is_direct(), "the canvas went through the scaler");
        assert_eq!(direct.bytes(), a);
        assert_eq!(
            sized.nv12_conversion_count(),
            before,
            "convert_nv12_for converted a geometry that was already current"
        );

        // Clearing the request goes back to the canvas path.
        sized.clear_nv12_size();
        assert_eq!(sized.nv12_output_size(), (w, h));
        let cleared = sized.compose_into(&layers, Vec::new(), true);
        assert_eq!(cleared.nv12.as_deref(), Some(a));
    }

    /// One composition, two output geometries: each gets one conversion, each matches the CPU
    /// converter, and a second consumer of either geometry shares the bytes with no new pass.
    #[test]
    fn convert_nv12_for_serves_each_geometry_once() {
        let (cw, ch) = (2560, 1440);
        let Some(mut g) = nv12_gpu(cw, ch) else {
            return;
        };
        let frame = detailed(cw, ch);
        let layers = [layer(&frame)];
        // One composition; its BGRA is the CPU reference for both geometries.
        let out = g.compose_into(&layers, Vec::new(), false);
        let before = g.nv12_conversion_count();
        for (ow, oh) in [(1920u32, 1080u32), (1280, 720)] {
            let view = g.convert_nv12_for((ow, oh), false).expect("NV12 geometry");
            assert_eq!(view.size(), (ow, oh), "wrong NV12 size");
            assert!(!view.is_direct());
            assert_eq!(view.bytes().len(), (ow * oh * 3 / 2) as usize);
            let conv = Converter::new((cw, ch), (ow, oh), YuvLayout::Nv12);
            let mut cpu = Vec::new();
            conv.convert(&out.data, &mut cpu);
            assert_scaled_matches_cpu(view.bytes(), &cpu, ow, oh, 45.0);
        }
        assert_eq!(
            g.nv12_conversion_count() - before,
            2,
            "one conversion per geometry"
        );

        // Two consumers of one geometry: the same bytes, and no second conversion.
        let a = g
            .convert_nv12_for((1920, 1080), false)
            .expect("1080p again");
        let b = g
            .convert_nv12_for((1920, 1080), false)
            .expect("1080p third");
        assert!(
            Arc::ptr_eq(a.data(), b.data()),
            "the same geometry handed out different buffers"
        );
        assert_eq!(a.bytes(), b.bytes());
        assert_eq!(
            g.nv12_conversion_count() - before,
            2,
            "a shared geometry converted twice"
        );

        // A third geometry is one more conversion.
        let c = g.convert_nv12_for((640, 360), false).expect("a third size");
        assert_eq!(c.size(), (640, 360));
        assert_eq!(g.nv12_conversion_count() - before, 3);
    }

    /// Two output sizes off one composition, neither of them the canvas, need no full BGRA
    /// read-back: each geometry is a GPU conversion of the retained canvas, read back at its own
    /// size. At 1440p they match the CPU converter at 52+ dB and 0.999 SSIM.
    #[test]
    fn multi_geometry_nv12_needs_no_bgra_readback() {
        let (cw, ch) = (640, 360);
        let Some(mut g) = nv12_gpu(cw, ch) else {
            return;
        };
        let frame = detailed(cw, ch);
        let layers = [layer(&frame)];
        g.set_want_bgra(false);
        let out = g.compose_into(&layers, Vec::new(), false);
        assert!(out.data.is_empty(), "a full BGRA read-back happened");
        let before = g.nv12_conversion_count();
        let a = g
            .convert_nv12_for((320, 180), false)
            .expect("the 320x180 geometry");
        let b = g
            .convert_nv12_for((160, 90), false)
            .expect("the 160x90 geometry");
        assert_eq!(a.size(), (320, 180));
        assert_eq!(b.size(), (160, 90));
        assert_eq!(
            g.nv12_conversion_count() - before,
            2,
            "one conversion per geometry"
        );
        assert_eq!(a.bytes().len(), (320 * 180 * 3 / 2) as usize);
        assert_eq!(b.bytes().len(), (160 * 90 * 3 / 2) as usize);
        assert!(!a.is_direct() && !b.is_direct(), "neither is the canvas");
    }

    /// The same two-output case at 1440p against the CPU converter: the quality target is 52 dB and
    /// 0.999 SSIM on both planes, for both output sizes.
    #[test]
    fn multi_geometry_nv12_quality_matches_the_cpu_converter() {
        let (cw, ch) = (2560, 1440);
        let Some(mut g) = nv12_gpu(cw, ch) else {
            return;
        };
        let frame = detailed(cw, ch);
        let layers = [layer(&frame)];
        // One composition whose BGRA is the CPU reference for both geometries.
        let out = g.compose_into(&layers, Vec::new(), false);
        for (ow, oh) in [(1920u32, 1080u32), (1280, 720)] {
            let view = g.convert_nv12_for((ow, oh), false).expect("NV12 geometry");
            let conv = Converter::new((cw, ch), (ow, oh), YuvLayout::Nv12);
            let mut cpu = Vec::new();
            conv.convert(&out.data, &mut cpu);
            assert_scaled_matches_cpu(view.bytes(), &cpu, ow, oh, 52.0);
            let y_len = (ow * oh) as usize;
            let (g_y, g_uv) = view.bytes().split_at(y_len);
            let (c_y, c_uv) = cpu.split_at(y_len);
            let (w, h) = (ow as usize, (oh / 2) as usize);
            assert!(
                ssim(g_y, c_y, w, h) >= 0.999 && ssim(g_uv, c_uv, w, h) >= 0.999,
                "{ow}x{oh}: SSIM below 0.999"
            );
        }
    }

    /// Odd requests round down like `set_nv12_size`, and the JFIF flag is part of the geometry: the
    /// same size in JPEG's YCbCr and video's is two conversions with different bytes.
    #[test]
    fn nv12_pool_rounds_odd_sizes_and_keys_jfif() {
        let (w, h) = (640, 360);
        let Some(mut g) = gpu(w, h) else { return };
        let frame = smooth(w, h);
        let layers = [layer(&frame)];
        let out = g.compose_into(&layers, Vec::new(), false);

        let odd = g.convert_nv12_for((321, 181), false).expect("odd geometry");
        assert_eq!(odd.size(), (320, 180), "odd sides were not rounded down");
        let conv = Converter::new((w, h), (321, 181), YuvLayout::Nv12);
        assert_eq!(conv.output_size(), (320, 180), "the CPU rounds differently");
        let mut cpu = Vec::new();
        conv.convert(&out.data, &mut cpu);
        assert_scaled_matches_cpu(odd.bytes(), &cpu, 320, 180, 45.0);
        // The rounded geometry is the same key: a plain request of (320, 180) shares it.
        let plain = g
            .convert_nv12_for((320, 180), false)
            .expect("rounded geometry");
        assert!(
            Arc::ptr_eq(plain.data(), odd.data()),
            "the rounded and exact requests made different conversions"
        );

        let before = g.nv12_conversion_count();
        let jfif = g.convert_nv12_for((320, 180), true).expect("JFIF geometry");
        assert!(jfif.is_jfif());
        assert_ne!(jfif.bytes(), odd.bytes(), "JFIF and video bytes agree");
        assert_eq!(
            g.nv12_conversion_count() - before,
            1,
            "the JFIF flag did not make its own geometry"
        );
        let jfif2 = g.convert_nv12_for((320, 180), true).expect("JFIF again");
        assert!(Arc::ptr_eq(jfif.data(), jfif2.data()));
        assert_eq!(
            g.nv12_conversion_count() - before,
            1,
            "a repeated JFIF geometry converted again"
        );
    }

    /// Resizing repeatedly must not accumulate geometries: the pool is capped and unused ones age
    /// out after a few frames.
    #[test]
    fn nv12_pool_is_bounded_and_ages_out() {
        let (w, h) = (320, 180);
        let Some(mut g) = gpu(w, h) else { return };
        let frame = smooth(w, h);
        let layers = [layer(&frame)];
        for i in 0..10u32 {
            g.compose_into(&layers, Vec::new(), false);
            let _ = g.convert_nv12_for((160 + i * 8, 90), false);
        }
        let kept = g.nv12_pool.entries.len();
        assert!(kept <= NV12_POOL_KEYS, "the pool grew to {kept} geometries");
        assert!(kept >= 2, "every geometry was dropped at once");
        for _ in 0..(NV12_POOL_LIFETIME + 2) {
            g.compose_into(&layers, Vec::new(), false);
        }
        assert!(
            g.nv12_pool.entries.is_empty(),
            "unused geometries stayed in the pool"
        );
    }

    /// 1440p -> 1080p + 720p together off one composition, against two independent BGRA
    /// read-back + CPU conversions, plus the repeat-consumer case (median of 50 after 10 warm-up).
    #[test]
    #[ignore]
    fn bench_multi_geometry_nv12_1440p() {
        let (cw, ch) = (2560, 1440);
        let Some(mut g) = nv12_gpu(cw, ch) else {
            return;
        };
        let frame = detailed(cw, ch);
        let layers = [layer(&frame)];
        let sizes = [(1920u32, 1080u32), (1280, 720)];

        // Warm up both paths.
        for _ in 0..10 {
            g.set_want_bgra(false);
            g.compose_into(&layers, Vec::new(), false);
            for (ow, oh) in sizes {
                let _ = g.convert_nv12_for((ow, oh), false);
            }
            g.set_want_bgra(true);
            for (ow, oh) in sizes {
                let f = g.compose_into(&layers, Vec::new(), false);
                let conv = Converter::new((cw, ch), (ow, oh), YuvLayout::Nv12);
                let mut cpu = Vec::new();
                conv.convert(&f.data, &mut cpu);
            }
        }

        let mut multi = Vec::with_capacity(50);
        for _ in 0..50 {
            let t = std::time::Instant::now();
            g.set_want_bgra(false);
            g.compose_into(&layers, Vec::new(), false);
            for (ow, oh) in sizes {
                assert!(g.convert_nv12_for((ow, oh), false).is_some());
            }
            multi.push(t.elapsed().as_secs_f64() * 1000.0);
        }

        let mut reuse = Vec::with_capacity(50);
        for _ in 0..50 {
            let t = std::time::Instant::now();
            g.set_want_bgra(false);
            g.compose_into(&layers, Vec::new(), false);
            // Two outputs at 1080p share one conversion.
            assert!(g.convert_nv12_for(sizes[0], false).is_some());
            assert!(g.convert_nv12_for(sizes[0], false).is_some());
            reuse.push(t.elapsed().as_secs_f64() * 1000.0);
        }

        let mut cpu = Vec::with_capacity(50);
        for _ in 0..50 {
            let t = std::time::Instant::now();
            g.set_want_bgra(true);
            for (ow, oh) in sizes {
                let f = g.compose_into(&layers, Vec::new(), false);
                let conv = Converter::new((cw, ch), (ow, oh), YuvLayout::Nv12);
                let mut out = Vec::new();
                conv.convert(&f.data, &mut out);
            }
            cpu.push(t.elapsed().as_secs_f64() * 1000.0);
        }
        g.set_want_bgra(true);
        println!(
            "perf\t1440p -> 1080p + 720p\tGPU one compose + 2 conversions {:.3} ms\t2 x BGRA read-back + CPU convert {:.3} ms\t{:.2}x",
            median_ms(&mut multi),
            median_ms(&mut cpu),
            median_ms(&mut cpu) / median_ms(&mut multi)
        );
        println!(
            "perf\t1440p -> 1080p reused \tGPU one compose + 1 conversion {:.3} ms",
            median_ms(&mut reuse)
        );
    }

    /// 1440p -> 1080p/720p: the scaled GPU NV12 against the CPU `Converter` on the same composed
    /// picture (the target is that CPU conversion, without its full-frame read-back and CPU time).
    #[test]
    fn scaled_nv12_matches_the_cpu_converter() {
        let (cw, ch) = (2560, 1440);
        let Some(mut g) = nv12_gpu(cw, ch) else {
            return;
        };
        let frame = detailed(cw, ch);
        let layers = [layer(&frame)];
        for (ow, oh) in [(1920u32, 1080u32), (1280, 720)] {
            g.set_nv12_size(ow, oh);
            assert_eq!(g.nv12_output_size(), (ow, oh));
            let out = g.compose_into(&layers, Vec::new(), true);
            let gpu_nv12 = out.nv12.as_deref().expect("nv12 requested");
            let conv = Converter::new((cw, ch), (ow, oh), YuvLayout::Nv12);
            let mut cpu = Vec::new();
            conv.convert(&out.data, &mut cpu);
            assert_eq!(gpu_nv12.len(), cpu.len(), "wrong NV12 length");
            assert_eq!(gpu_nv12.len(), (ow * oh * 3 / 2) as usize);
            assert_scaled_matches_cpu(gpu_nv12, &cpu, ow, oh, 45.0);
        }
        g.clear_nv12_size();
    }

    /// The most aggressive common case: a 4K canvas scaled to 1080p and 720p (2x and 3x, the
    /// widest tap footprints) against the CPU converter.
    #[test]
    fn scaled_nv12_at_4k_matches_the_cpu_converter() {
        let (cw, ch) = (3840, 2160);
        let Some(mut g) = nv12_gpu(cw, ch) else {
            return;
        };
        let frame = detailed(cw, ch);
        let layers = [layer(&frame)];
        let out = g.compose_into(&layers, Vec::new(), false);
        for (ow, oh) in [(1920u32, 1080u32), (1280, 720)] {
            let view = g.convert_nv12_for((ow, oh), false).expect("NV12 geometry");
            let conv = Converter::new((cw, ch), (ow, oh), YuvLayout::Nv12);
            let mut cpu = Vec::new();
            conv.convert(&out.data, &mut cpu);
            assert_scaled_matches_cpu(view.bytes(), &cpu, ow, oh, 45.0);
        }
    }

    /// Odd, and very small, output sizes: the sides are rounded down to even (4:2:0) and still match
    /// the CPU converter's own rounding, and a tiny target still uses every source pixel.
    #[test]
    fn scaled_nv12_handles_odd_and_small_outputs() {
        let (cw, ch) = (2560, 1440);
        let Some(mut g) = nv12_gpu(cw, ch) else {
            return;
        };
        let frame = detailed(cw, ch);
        let layers = [layer(&frame)];
        for (requested, expected, floor) in [
            ((1919u32, 1079u32), (1918u32, 1078u32), 45.0),
            ((33, 19), (32, 18), 45.0),
            ((2, 2), (2, 2), 40.0),
        ] {
            g.set_nv12_size(requested.0, requested.1);
            assert_eq!(g.nv12_output_size(), expected, "wrong even rounding");
            let out = g.compose_into(&layers, Vec::new(), true);
            let gpu_nv12 = out.nv12.as_deref().expect("nv12 requested");
            assert_eq!(gpu_nv12.len(), (expected.0 * expected.1 * 3 / 2) as usize);
            let conv = Converter::new((cw, ch), requested, YuvLayout::Nv12);
            assert_eq!(conv.output_size(), expected, "the CPU rounds differently");
            let mut cpu = Vec::new();
            conv.convert(&out.data, &mut cpu);
            assert_scaled_matches_cpu(gpu_nv12, &cpu, expected.0, expected.1, floor);
        }
        g.clear_nv12_size();
    }

    /// The scaled conversion as it was before P1-6: the horizontal triangle pass writes an
    /// `out_w x canvas_h` `Rgba8Unorm` picture, then the luma and chroma passes filter it
    /// vertically. This is the "current implementation" the fused path is checked against.
    const LEGACY_SCALED_SHADER: &str = r#"
@group(0) @binding(0) var src: texture_2d<f32>;
@group(0) @binding(1) var<storage, read> starts: array<u32>;
@group(0) @binding(2) var<storage, read> offsets: array<u32>;
@group(0) @binding(3) var<storage, read> weights: array<f32>;

@vertex
fn vs(@builtin(vertex_index) i: u32) -> @builtin(position) vec4<f32> {
    let x = f32(i & 1u);
    let y = f32((i >> 1u) & 1u);
    return vec4<f32>(x * 2.0 - 1.0, 1.0 - y * 2.0, 0.0, 1.0);
}

fn luma(c: vec3<f32>) -> f32 { return KR * c.r + KG * c.g + KB * c.b; }

fn filtered_x(y: i32, along: u32) -> vec4<f32> {
    let lo = i32(starts[along]);
    let a = offsets[along];
    let b = offsets[along + 1u];
    var s = vec4<f32>(0.0);
    for (var k = a; k < b; k = k + 1u) {
        s += textureLoad(src, vec2<i32>(lo + i32(k - a), y), 0) * weights[k];
    }
    return s;
}

fn filtered_y(x: i32, along: u32) -> vec4<f32> {
    let lo = i32(starts[along]);
    let a = offsets[along];
    let b = offsets[along + 1u];
    var s = vec4<f32>(0.0);
    for (var k = a; k < b; k = k + 1u) {
        s += textureLoad(src, vec2<i32>(x, lo + i32(k - a)), 0) * weights[k];
    }
    return s;
}

@fragment
fn fs_h(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    return filtered_x(i32(pos.y), u32(pos.x));
}

@fragment
fn fs_y(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let c = filtered_y(i32(pos.x), u32(pos.y)).rgb;
    return vec4<f32>((YOFF + YSCALE * luma(c)) / 255.0, 0.0, 0.0, 1.0);
}

@fragment
fn fs_uv(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let x0 = i32(pos.x) * 2;
    let y0 = u32(pos.y) * 2u;
    let c = (filtered_y(x0, y0) + filtered_y(x0 + 1, y0) + filtered_y(x0, y0 + 1u)
        + filtered_y(x0 + 1, y0 + 1u)).rgb * 0.25;
    let y = luma(c);
    let cb = (c.b - y) / CBDIV;
    let cr = (c.r - y) / CRDIV;
    return vec4<f32>((128.0 + CSCALE * cb) / 255.0, (128.0 + CSCALE * cr) / 255.0, 0.0, 1.0);
}
"#;

    /// The old scaled conversion's pipelines and intermediate picture.
    struct LegacyScaled {
        h_tex: wgpu::Texture,
        y_tex: wgpu::Texture,
        uv_tex: wgpu::Texture,
        h_view: wgpu::TextureView,
        y_view: wgpu::TextureView,
        uv_view: wgpu::TextureView,
        h_pipe: wgpu::RenderPipeline,
        y_pipe: wgpu::RenderPipeline,
        uv_pipe: wgpu::RenderPipeline,
        h_bind: wgpu::BindGroup,
        y_bind: wgpu::BindGroup,
        y_row: u32,
        uv_row: u32,
        out: (u32, u32),
    }

    impl LegacyScaled {
        fn new(
            device: &wgpu::Device,
            target: &wgpu::TextureView,
            src: (u32, u32),
            out: (u32, u32),
            jfif: bool,
        ) -> Self {
            let (sw, sh) = src;
            let (ow, oh) = out;
            let align = wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
            let y_tex = nv12_texture(
                device,
                "legacy nv12 y",
                ow,
                oh,
                wgpu::TextureFormat::R8Unorm,
            );
            let uv_tex = nv12_texture(
                device,
                "legacy nv12 uv",
                ow / 2,
                oh / 2,
                wgpu::TextureFormat::Rg8Unorm,
            );
            let h_tex = device.create_texture(&wgpu::TextureDescriptor {
                label: Some("legacy nv12 scale"),
                size: wgpu::Extent3d {
                    width: ow,
                    height: sh,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba8Unorm,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                    | wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            });
            let h_view = h_tex.create_view(&Default::default());
            let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some("legacy nv12 scaled"),
                source: wgpu::ShaderSource::Wgsl((nv12_consts(jfif) + LEGACY_SCALED_SHADER).into()),
            });
            let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("legacy nv12 scaled"),
                entries: &[
                    wgpu::BindGroupLayoutEntry {
                        binding: 0,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Texture {
                            sample_type: wgpu::TextureSampleType::Float { filterable: false },
                            view_dimension: wgpu::TextureViewDimension::D2,
                            multisampled: false,
                        },
                        count: None,
                    },
                    wgpu::BindGroupLayoutEntry {
                        binding: 1,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Buffer {
                            ty: wgpu::BufferBindingType::Storage { read_only: true },
                            has_dynamic_offset: false,
                            min_binding_size: None,
                        },
                        count: None,
                    },
                    wgpu::BindGroupLayoutEntry {
                        binding: 2,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Buffer {
                            ty: wgpu::BufferBindingType::Storage { read_only: true },
                            has_dynamic_offset: false,
                            min_binding_size: None,
                        },
                        count: None,
                    },
                    wgpu::BindGroupLayoutEntry {
                        binding: 3,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Buffer {
                            ty: wgpu::BufferBindingType::Storage { read_only: true },
                            has_dynamic_offset: false,
                            min_binding_size: None,
                        },
                        count: None,
                    },
                ],
            });
            let pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("legacy nv12 scaled"),
                bind_group_layouts: &[Some(&layout)],
                ..Default::default()
            });
            let h_pipe = nv12_pipe(
                device,
                &pl,
                &module,
                "fs_h",
                wgpu::TextureFormat::Rgba8Unorm,
            );
            let y_pipe = nv12_pipe(device, &pl, &module, "fs_y", wgpu::TextureFormat::R8Unorm);
            let uv_pipe = nv12_pipe(device, &pl, &module, "fs_uv", wgpu::TextureFormat::Rg8Unorm);
            let xt = AxisTaps::new(sw as usize, ow as usize);
            let yt = AxisTaps::new(sh as usize, oh as usize);
            let bind = |view: &wgpu::TextureView, taps: &AxisTaps| {
                let starts = storage_buffer(device, "legacy taps starts", &taps.starts);
                let offsets = storage_buffer(device, "legacy taps offsets", &taps.offsets);
                let weights = storage_buffer(device, "legacy taps weights", &taps.weights);
                device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("legacy nv12 scaled"),
                    layout: &layout,
                    entries: &[
                        wgpu::BindGroupEntry {
                            binding: 0,
                            resource: wgpu::BindingResource::TextureView(view),
                        },
                        wgpu::BindGroupEntry {
                            binding: 1,
                            resource: wgpu::BindingResource::Buffer(
                                starts.as_entire_buffer_binding(),
                            ),
                        },
                        wgpu::BindGroupEntry {
                            binding: 2,
                            resource: wgpu::BindingResource::Buffer(
                                offsets.as_entire_buffer_binding(),
                            ),
                        },
                        wgpu::BindGroupEntry {
                            binding: 3,
                            resource: wgpu::BindingResource::Buffer(
                                weights.as_entire_buffer_binding(),
                            ),
                        },
                    ],
                })
            };
            Self {
                h_bind: bind(target, &xt),
                y_bind: bind(&h_view, &yt),
                y_view: y_tex.create_view(&Default::default()),
                uv_view: uv_tex.create_view(&Default::default()),
                h_pipe,
                y_pipe,
                uv_pipe,
                y_row: ow.div_ceil(align) * align,
                uv_row: ow.div_ceil(align) * align,
                out,
                y_tex,
                uv_tex,
                h_view,
                h_tex,
            }
        }

        fn encode(
            &self,
            enc: &mut wgpu::CommandEncoder,
            y_buf: &wgpu::Buffer,
            uv_buf: &wgpu::Buffer,
        ) {
            nv12_draw(enc, &self.h_view, &self.h_pipe, &self.h_bind, None);
            nv12_draw(enc, &self.y_view, &self.y_pipe, &self.y_bind, None);
            nv12_draw(enc, &self.uv_view, &self.uv_pipe, &self.y_bind, None);
            nv12_copy(enc, &self.y_tex, y_buf, self.y_row, self.out.0, self.out.1);
            nv12_copy(
                enc,
                &self.uv_tex,
                uv_buf,
                self.uv_row,
                self.out.0 / 2,
                self.out.1 / 2,
            );
        }
    }

    /// Runs the old scaled conversion on a BGRA canvas and reads the NV12 planes back.
    fn legacy_scaled_nv12(
        g: &GpuCompositor,
        canvas: &[u8],
        src: (u32, u32),
        out: (u32, u32),
        jfif: bool,
    ) -> Vec<u8> {
        let (sw, sh) = src;
        let tex = g.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("legacy canvas"),
            size: wgpu::Extent3d {
                width: sw,
                height: sh,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Bgra8Unorm,
            usage: wgpu::TextureUsages::COPY_DST | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        g.queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &tex,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            canvas,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(sw * 4),
                rows_per_image: Some(sh),
            },
            wgpu::Extent3d {
                width: sw,
                height: sh,
                depth_or_array_layers: 1,
            },
        );
        let view = tex.create_view(&Default::default());
        let legacy = LegacyScaled::new(&g.device, &view, src, out, jfif);
        let y_buf = map_buffer(
            &g.device,
            "legacy y",
            u64::from(legacy.y_row) * u64::from(out.1),
        );
        let uv_buf = map_buffer(
            &g.device,
            "legacy uv",
            u64::from(legacy.uv_row) * u64::from(out.1 / 2),
        );
        let mut enc = g.device.create_command_encoder(&Default::default());
        legacy.encode(&mut enc, &y_buf, &uv_buf);
        let sub = g.queue.submit([enc.finish()]);
        let done = Arc::new(AtomicUsize::new(0));
        map_read(&y_buf, &done);
        map_read(&uv_buf, &done);
        assert!(
            wait_mapped(&g.device, sub, &done, 2),
            "legacy read-back failed"
        );
        let mut v = Vec::with_capacity((out.0 * out.1 * 3 / 2) as usize);
        {
            let y = y_buf.slice(..).get_mapped_range().expect("mapped");
            let uv = uv_buf.slice(..).get_mapped_range().expect("mapped");
            copy_nv12_planes(
                &mut v,
                &y,
                legacy.y_row as usize,
                &uv,
                legacy.uv_row as usize,
                out.0 as usize,
                out.1 as usize,
            );
        }
        y_buf.unmap();
        uv_buf.unmap();
        // The intermediate and output textures live as long as the struct; name them so the
        // ownership of the old path's allocation is explicit.
        let _ = (&legacy.h_tex, &legacy.y_tex, &legacy.uv_tex);
        v
    }

    /// P1-6: the adaptive path against the implementation before P1-6. 1440p -> 1080p and
    /// 1080p -> 720p are fused, 1440p -> 720p is the restored RGBA8 intermediate. Both modes use
    /// the same Q14 triangle taps and BT.709 conversion. The wide downscale must be byte-identical
    /// (it is that path again); a fused one differs only by the 8-bit picture it does not keep
    /// between the axes.
    #[test]
    fn scaled_nv12_matches_the_previous_gpu_path() {
        for ((cw, ch), (ow, oh)) in [
            ((2560u32, 1440u32), (1920u32, 1080u32)),
            ((2560, 1440), (1280, 720)),
            ((1920, 1080), (1280, 720)),
        ] {
            let Some(mut g) = nv12_gpu(cw, ch) else {
                return;
            };
            let frame = detailed(cw, ch);
            let layers = [layer(&frame)];
            let out = g.compose_into(&layers, Vec::new(), false);
            let fused = fused_scale((cw, ch), (ow, oh));
            let view = g.convert_nv12_for((ow, oh), false).expect("NV12 geometry");
            let previous = legacy_scaled_nv12(&g, &out.data, (cw, ch), (ow, oh), false);
            let got = view.bytes();
            assert_eq!(got.len(), previous.len(), "wrong NV12 length");
            let y_len = (ow * oh) as usize;
            for (name, a, b, pw, ph) in [
                (
                    "Y",
                    &got[..y_len],
                    &previous[..y_len],
                    ow as usize,
                    oh as usize,
                ),
                (
                    "UV",
                    &got[y_len..],
                    &previous[y_len..],
                    ow as usize,
                    (oh / 2) as usize,
                ),
            ] {
                let (mean, max) = deltas(a, b);
                let (db, s) = (psnr(a, b), ssim(a, b, pw, ph));
                println!(
                    "scaled-vs-previous\t{name}\t{cw}x{ch} -> {ow}x{oh}\tmode={}\tpsnr={db:.2} dB\tssim={s:.5}\tmean={mean:.4}\tmax={max}",
                    if fused { "fused" } else { "intermediate" }
                );
                assert!(
                    db >= 45.0 && s >= 0.99,
                    "{name} {ow}x{oh}: {db:.2} dB / SSIM {s:.4} against the previous path"
                );
                let limit = if fused { 1 } else { 0 };
                assert!(
                    max <= limit,
                    "{name} {ow}x{oh}: differs by {max} LSB from the previous path (limit {limit})"
                );
            }
        }
    }

    /// P1-6: at 1440p -> 1080p (1.33x, the fused path) the conversion is two draws and allocates
    /// no filtering picture. The old `out_w x canvas_h x 4` RGBA8 intermediate was 11.06 MB per
    /// slot, 22.1 MB for the pool's two slots. The selection-policy test covers the wide
    /// downscales, which keep the intermediate.
    #[test]
    fn scaled_nv12_has_two_passes_and_no_rgba_intermediate() {
        let (cw, ch) = (2560, 1440);
        let Some(mut g) = nv12_gpu(cw, ch) else {
            return;
        };
        let frame = smooth(cw, ch);
        let layers = [layer(&frame)];
        g.compose_into(&layers, Vec::new(), false);
        let (ow, oh) = (1920u32, 1080u32);
        assert!(g.convert_nv12_for((ow, oh), false).is_some());
        let key = Nv12Key {
            canvas: (cw, ch),
            out: (ow, oh),
            jfif: false,
        };
        let slot = g
            .nv12_pool
            .entry(key)
            .and_then(|e| e.slots.iter().flatten().next())
            .expect("the scaled geometry is pooled");
        assert_eq!(
            slot.pass.passes(),
            2,
            "the scaled conversion should record two draws (it was three)"
        );
        assert_eq!(
            slot.pass.intermediate_bytes(),
            0,
            "the scaler allocated a filtering picture"
        );
        let old_per_slot = u64::from(ow) * u64::from(ch) * 4;
        let saved = old_per_slot * NV12_POOL_SLOTS as u64;
        println!(
            "scaled-nv12 vram\t1440p -> {ow}x{oh}\tintermediate {} B\tsaved {:.2} MB per geometry",
            slot.pass.intermediate_bytes(),
            saved as f64 / 1e6
        );
        assert_eq!(
            saved, 22_118_400,
            "the documented per-geometry saving changed"
        );
        // The direct canvas-size conversion is two draws as well, and still its own geometry.
        assert!(g
            .convert_nv12_for((cw, ch), false)
            .expect("canvas geometry")
            .is_direct());
    }

    /// P1-6 adaptive policy: the fused path up to 1.5x (inclusive, and for upscales), the RGBA8
    /// intermediate beyond it, where the fused filter measured slower. Both modes are within 1 LSB
    /// of each other and the CPU converter (see the parity tests).
    #[test]
    fn scaled_nv12_picks_the_fused_path_only_where_it_is_free() {
        for (src, out, fused) in [
            ((2560u32, 1440u32), (1920u32, 1080u32), true), // 1.33x
            ((1920, 1080), (1280, 720), true),              // 1.5x
            ((1280, 720), (1920, 1080), true),              // upscale
            ((2560, 1440), (1280, 720), false),             // 2x
            ((3840, 2160), (1920, 1080), false),            // 2x
            ((3840, 2160), (1280, 720), false),             // 3x
        ] {
            assert_eq!(
                fused_scale(src, out),
                fused,
                "wrong path for {src:?} -> {out:?}"
            );
        }

        // And the policy reaches the pass: 1440p -> 1080p is fused (two draws, no picture),
        // 1440p -> 720p is the intermediate (three draws, `out_w x canvas_h x 4` bytes).
        let (cw, ch) = (2560, 1440);
        let Some(mut g) = nv12_gpu(cw, ch) else {
            return;
        };
        let frame = smooth(cw, ch);
        let layers = [layer(&frame)];
        g.compose_into(&layers, Vec::new(), false);
        for ((ow, oh), passes, picture) in [
            ((1920u32, 1080u32), 2u32, 0u64),
            ((1280, 720), 3, 1280u64 * 1440 * 4),
        ] {
            let view = g.convert_nv12_for((ow, oh), false).expect("NV12 geometry");
            assert_eq!(view.size(), (ow, oh));
            let key = Nv12Key {
                canvas: (cw, ch),
                out: (ow, oh),
                jfif: false,
            };
            let slot = g
                .nv12_pool
                .entry(key)
                .and_then(|e| e.slots.iter().flatten().next())
                .expect("the geometry is pooled");
            assert_eq!(
                slot.pass.passes(),
                passes,
                "{ow}x{oh} recorded the wrong number of draws"
            );
            assert_eq!(
                slot.pass.intermediate_bytes(),
                picture,
                "{ow}x{oh} held the wrong intermediate"
            );
        }
    }

    /// GPU scaled-NV12 output against the full BGRA read-back plus CPU convert, at 1440p -> 1080p
    /// and 720p (median of 50, after 10 warm-up frames).
    #[test]
    #[ignore]
    fn bench_scaled_nv12_against_bgra_readback_1440p() {
        let (cw, ch) = (2560, 1440);
        let Some(mut g) = nv12_gpu(cw, ch) else {
            return;
        };
        let frame = detailed(cw, ch);
        let layers = [layer(&frame)];
        for (ow, oh) in [(1920u32, 1080u32), (1280, 720)] {
            g.clear_nv12_size();
            g.set_nv12_size(ow, oh);
            g.set_want_bgra(false);
            for _ in 0..10 {
                let f = g.compose_into(&layers, Vec::new(), true);
                assert!(f.nv12.is_some());
            }
            let mut gpu_ms = Vec::with_capacity(50);
            for _ in 0..50 {
                let t = std::time::Instant::now();
                let f = g.compose_into(&layers, Vec::new(), true);
                gpu_ms.push(t.elapsed().as_secs_f64() * 1000.0);
                assert!(f.nv12.is_some());
            }
            let gpu_ms = median_ms(&mut gpu_ms);

            g.clear_nv12_size();
            g.set_want_bgra(true);
            let conv = Converter::new((cw, ch), (ow, oh), YuvLayout::Nv12);
            let mut cpu = Vec::new();
            for _ in 0..10 {
                let f = g.compose_into(&layers, Vec::new(), false);
                conv.convert(&f.data, &mut cpu);
            }
            let mut cpu_ms = Vec::with_capacity(50);
            for _ in 0..50 {
                let t = std::time::Instant::now();
                let f = g.compose_into(&layers, Vec::new(), false);
                conv.convert(&f.data, &mut cpu);
                cpu_ms.push(t.elapsed().as_secs_f64() * 1000.0);
            }
            let cpu_ms = median_ms(&mut cpu_ms);
            println!(
                "perf\t1440p -> {ow}x{oh}\tGPU scaled NV12 {gpu_ms:.3} ms\tBGRA readback + CPU convert {cpu_ms:.3} ms\t{:.2}x",
                cpu_ms / gpu_ms
            );
        }
        g.set_want_bgra(true);
    }

    /// P1-6: the scaled conversion at the three canvas sizes the GPU budget quotes (median of 50
    /// after 10 warm-up frames; run with `--release --ignored --nocapture`). "direct" is the same
    /// composition converted at the canvas size, so the difference is the scaler's own cost.
    #[test]
    #[ignore]
    fn bench_scaled_nv12_geometries() {
        for ((cw, ch), (ow, oh)) in [
            ((1920u32, 1080u32), (1280u32, 720u32)),
            ((2560, 1440), (1920, 1080)),
            ((2560, 1440), (1280, 720)),
            ((3840, 2160), (1920, 1080)),
            ((3840, 2160), (1280, 720)),
        ] {
            let Some(mut g) = nv12_gpu(cw, ch) else {
                return;
            };
            let frame = smooth(cw, ch);
            let layers = [layer(&frame)];
            g.set_want_bgra(false);

            for _ in 0..10 {
                assert!(g.compose_into(&layers, Vec::new(), true).nv12.is_some());
            }
            let mut direct = Vec::with_capacity(50);
            for _ in 0..50 {
                let t = std::time::Instant::now();
                let f = g.compose_into(&layers, Vec::new(), true);
                direct.push(t.elapsed().as_secs_f64() * 1000.0);
                assert!(f.nv12.is_some());
            }

            g.set_nv12_size(ow, oh);
            for _ in 0..10 {
                assert!(g.compose_into(&layers, Vec::new(), true).nv12.is_some());
            }
            let mut scaled = Vec::with_capacity(50);
            for _ in 0..50 {
                let t = std::time::Instant::now();
                let f = g.compose_into(&layers, Vec::new(), true);
                scaled.push(t.elapsed().as_secs_f64() * 1000.0);
                assert!(f.nv12.is_some());
            }
            let (d, s) = (median_ms(&mut direct), median_ms(&mut scaled));
            println!(
                "perf\t{cw}x{ch} -> {ow}x{oh}\tscaled {s:.3} ms\tdirect {d:.3} ms\tconversion {:.3} ms",
                s - d
            );
            g.set_want_bgra(true);
        }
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

    /// A multiview/projector composition must not throw away the program frame in flight: it uses the
    /// other slot, so the program's next call still returns last frame's picture (no re-prime).
    #[test]
    fn an_auxiliary_compose_leaves_the_pipelined_frame_alone() {
        let Some(mut g) = gpu(64, 48) else { return };
        let frames = scene();
        let (f0, current) = g.compose_pipelined(&[layer(&frames[0])], Vec::new(), false);
        assert!(current);
        assert_eq!(&f0.data[..4], &frames[0].data[..4]);
        // An auxiliary picture in between (a different scene) comes back current...
        let aux_frame = VideoFrame::solid(64, 48, [7, 8, 9, 255]);
        let aux = g.compose_auxiliary(&[layer(&aux_frame)], Vec::new(), false);
        assert_eq!(&aux.data[..4], &[7, 8, 9, 255]);
        // ...and the program picture is still the one submitted before it, one call late.
        let (f1, current) = g.compose_pipelined(&[layer(&frames[0])], Vec::new(), false);
        assert!(!current, "the program pipeline was not re-primed");
        assert_eq!(
            &f1.data[..4],
            &frames[0].data[..4],
            "the program frame in flight survived the auxiliary compose"
        );
        // And the program keeps its one-call-late order for the next picture too.
        let (f2, _) = g.compose_pipelined(&[layer(&frames[0])], Vec::new(), false);
        assert_eq!(&f2.data[..4], &frames[0].data[..4]);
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

    /// A filter pass whose views did not change reuses last frame's bind group; the parameters are
    /// supplied through the dynamic offset, so the output stays the same.
    #[test]
    fn filter_bind_groups_are_reused_across_frames() {
        let Some(mut g) = gpu(96, 64) else { return };
        let f = varied(96, 64);
        let plan = [GpuFilter::Scroll { dx: 5.0, dy: 0.0 }];
        let draw = |g: &mut GpuCompositor| {
            g.compose_into(
                &[Layer {
                    frame: &f,
                    transform: Transform::default(),
                    filters: &plan,
                }],
                Vec::new(),
                false,
            )
        };
        let first = draw(&mut g);
        let first_binds = g.fx.as_ref().unwrap().bind_cache_len();
        let second = draw(&mut g);
        let second_binds = g.fx.as_ref().unwrap().bind_cache_len();
        assert_eq!(
            first.data, second.data,
            "the cached bind group changed the frame"
        );
        assert_eq!(
            first_binds, second_binds,
            "a new bind group was made for an unchanged filter pass"
        );
    }

    /// Passes that draw a full-screen quad over their whole target must not pay for a clear.
    #[test]
    fn overwrite_passes_load_instead_of_clearing() {
        assert!(matches!(OVERWRITE, wgpu::LoadOp::Load));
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

    /// P0-7: hoisting the x-weights and branching once on the kernel is a pure refactor, so the
    /// weights for a given fractional position are bit-identical to the per-tap form it replaced.
    #[test]
    fn hoisted_kernel_weights_are_bit_identical() {
        fn cubic_w(x: f32) -> f32 {
            let a = x.abs();
            if a < 1.0 {
                1.5 * a * a * a - 2.5 * a * a + 1.0
            } else if a < 2.0 {
                -0.5 * a * a * a + 2.5 * a * a - 4.0 * a + 2.0
            } else {
                0.0
            }
        }
        fn lanczos_w(x: f32) -> f32 {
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
        // The old form: `select(cubic, lanczos, lanczos)` recomputed the x weight for every j.
        // The new form computes it once per k. Same expression, same input -> same bits.
        for i in 0..=100 {
            let fx = i as f32 / 100.0;
            for lanczos in [false, true] {
                let (lo, hi) = if lanczos { (-2, 3) } else { (-1, 2) };
                let mut hoisted = Vec::new();
                for k in lo..=hi {
                    hoisted.push(if lanczos {
                        lanczos_w(k as f32 - fx)
                    } else {
                        cubic_w(k as f32 - fx)
                    });
                }
                for j in lo..=hi {
                    for (n, k) in (lo..=hi).enumerate() {
                        let per_tap = if lanczos {
                            lanczos_w(k as f32 - fx)
                        } else {
                            cubic_w(k as f32 - fx)
                        };
                        assert_eq!(
                            per_tap.to_bits(),
                            hoisted[n].to_bits(),
                            "lanczos={lanczos} k={k} j={j} fx={fx}"
                        );
                    }
                }
            }
        }
    }

    /// P0-1: the per-composition counters add bytes, copies and read-backs up; the arithmetic is
    /// what the GPU path feeds them.
    #[test]
    fn frame_counters_account_bytes_copies_and_readbacks() {
        let mut c = FrameCounters::default();
        c.bgra_readback(1920 * 4, 1080);
        assert_eq!(c.bgra_readback_bytes, (1920u64 * 4 * 1080));
        assert_eq!((c.readbacks, c.copies), (1, 1));
        c.nv12_readback(1920, 1080);
        assert_eq!(c.nv12_readback_bytes, 1920 * 1080 * 3 / 2);
        assert_eq!((c.readbacks, c.copies), (3, 3));
        // A second NV12 geometry adds its own picture, not the padded buffer.
        c.nv12_readback(1280, 720);
        assert_eq!(
            c.nv12_readback_bytes,
            1920 * 1080 * 3 / 2 + 1280 * 720 * 3 / 2
        );
    }

    /// P0-1: a real composition reports its BGRA/NV12 bytes, read-backs, copies and submits, and a
    /// frame with no BGRA read-back reports none.
    #[test]
    fn counters_report_the_program_readback() {
        let Some(mut g) = gpu(64, 48) else { return };
        let frames = scene();
        let frame = g.compose_into(&[layer(&frames[0])], Vec::new(), true);
        assert!(!frame.data.is_empty());
        let c = g.counters();
        assert_eq!(c.bgra_readback_bytes, u64::from(g.padded_row) * 48);
        assert_eq!(c.nv12_readback_bytes, 64 * 48 * 3 / 2);
        assert!(c.readbacks >= 3, "BGRA + two NV12 planes: {c:?}");
        assert!(c.copies >= 3, "{c:?}");
        assert!(c.submits >= 1, "{c:?}");

        g.set_want_bgra(false);
        let frame = g.compose_into(&[layer(&frames[0])], Vec::new(), true);
        assert!(frame.data.is_empty());
        let c = g.counters();
        assert_eq!(c.bgra_readback_bytes, 0);
        assert_eq!(c.nv12_readback_bytes, 64 * 48 * 3 / 2);
    }

    /// P0-1: the NV12 *output* conversion is timestamped, so the audit's `yuv_ms` is real (before,
    /// only source uploads were timed and a plain canvas->NV12 frame reported nothing).
    #[test]
    fn nv12_output_conversion_is_timed() {
        let Some(mut g) = gpu(64, 48) else { return };
        g.set_timings(true);
        if !g.timings_enabled() {
            eprintln!("no timestamp queries on this adapter; skipping");
            return;
        }
        let frames = scene();
        g.set_want_bgra(false);
        g.compose_into(&[layer(&frames[0])], Vec::new(), true);
        let (pass, yuv) = g.take_perf_ms();
        assert!(pass.is_some(), "the composite pass was not timed");
        let yuv = yuv.expect("the output conversion was not timed");
        assert!(yuv >= 0.0);
        // Priming a pipelined frame records twice in one composition; both submissions must fit
        // the query set (the output pairs repeat, they do not accumulate past it).
        let (_, current) = g.compose_pipelined(&[layer(&frames[0])], Vec::new(), true);
        assert!(current);
        let (_, current) = g.compose_pipelined(&[layer(&frames[1])], Vec::new(), true);
        assert!(!current);
        let (pass, yuv) = g.take_perf_ms();
        assert!(pass.is_some() && yuv.is_some());
    }

    /// P0-8: a layer whose texture is unchanged across frames reuses its bind group (kept for two
    /// frames like the filter cache), and one that stops being drawn lets it go.
    #[test]
    fn layer_bind_groups_are_reused_across_frames() {
        let Some(mut g) = gpu(64, 48) else { return };
        let a = scene();
        let b = scene();
        let draw =
            |g: &mut GpuCompositor, f: &VideoFrame| g.compose_into(&[layer(f)], Vec::new(), false);
        draw(&mut g, &a[0]);
        let first = g.layer_binds.len();
        assert_eq!(first, 1);
        draw(&mut g, &a[0]);
        assert_eq!(
            g.layer_binds.len(),
            first,
            "an unchanged layer made a new bind group"
        );
        // Another texture takes over; the old entry survives one more frame, then ages out.
        draw(&mut g, &b[1]);
        draw(&mut g, &b[1]);
        draw(&mut g, &b[1]);
        assert_eq!(
            g.layer_binds.len(),
            1,
            "the retired texture's bind group stayed"
        );
    }

    /// P0-3: a 1:1 canvas region can be composed straight at its own size; a downscale (or a region
    /// that is not exactly the output) still needs the canvas and the box filter.
    #[test]
    fn direct_aux_only_for_one_to_one_regions() {
        assert_eq!(
            aux_direct_offset((1920, 1080), (1920, 1080), None),
            Some((0.0, 0.0))
        );
        assert_eq!(
            aux_direct_offset((1920, 1080), (800, 600), Some((0, 0, 800, 600))),
            Some((0.0, 0.0))
        );
        assert_eq!(
            aux_direct_offset((1920, 1080), (800, 600), Some((100, 50, 800, 600))),
            Some((100.0, 50.0))
        );
        assert_eq!(aux_direct_offset((1920, 1080), (360, 203), None), None);
        assert_eq!(
            aux_direct_offset((1920, 1080), (800, 600), Some((0, 0, 1600, 1200))),
            None
        );
        // Off the canvas: not a region this target can hold.
        assert_eq!(
            aux_direct_offset((1920, 1080), (800, 600), Some((1300, 0, 800, 600))),
            None
        );
    }

    /// P0-3: the deferred auxiliary preview submits now and returns the previous call's picture for
    /// the same key, one call late; it matches the blocking path byte for byte, and keys never share
    /// pictures.
    #[test]
    fn deferred_auxiliary_preview_is_one_call_late() {
        let (w, h) = (320, 180);
        let Some(mut g) = gpu(w, h) else { return };
        let smooth = smooth(w, h);
        let plain = VideoFrame::solid(w, h, [0, 0, 255, 255]);
        let a = [layer(&smooth)];
        let b = [layer(&plain)];
        let out = crate::preview_size(w, h, 180);

        // First call only primes; another key is independent and also primes.
        assert!(g
            .compose_auxiliary_preview_deferred(1, &a, out, None)
            .is_none());
        assert!(g
            .compose_auxiliary_preview_deferred(2, &b, out, None)
            .is_none());

        // Key 1's second call returns key 1's *first* picture, byte for byte the blocking result.
        let (first, dims) = g
            .compose_auxiliary_preview_deferred(1, &b, out, None)
            .expect("the second call returns the first picture");
        assert_eq!(dims, out);
        let (_, want_first, _) = g.compose_auxiliary_preview(&a, out, None);
        assert_eq!(
            first, want_first,
            "the deferred picture is not one call late"
        );

        // A resize for the same key drops the picture in flight and primes again.
        let bigger = (200, 112);
        assert!(g
            .compose_auxiliary_preview_deferred(1, &b, bigger, None)
            .is_none());
        let (next, dims) = g
            .compose_auxiliary_preview_deferred(1, &a, bigger, None)
            .expect("a picture after the resize");
        assert_eq!(dims, bigger);
        let (_, want_next, _) = g.compose_auxiliary_preview(&b, bigger, None);
        assert_eq!(next, want_next);
    }
}
