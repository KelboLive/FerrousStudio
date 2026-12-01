//! GPU compositor (wgpu: Direct3D 12 / Vulkan on Windows).
//!
//! Produces the same image as the CPU [`crate::Compositor`] (bilinear
//! sampling, with area averaging when a layer is shrunk, straight-alpha "over" blending in gamma space) so either can be
//! used interchangeably. Source textures are cached by frame identity, so
//! static sources (images, colors) are uploaded once, not every frame.

use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock};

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
fn kernel_sample(uv: vec2<f32>, lanczos: bool) -> vec4<f32> {
    let d = p.src.xy;
    let pos = uv * d - 0.5;
    let base = floor(pos);
    let f = pos - base;
    let r = select(1, 2, lanczos);
    var acc = vec4<f32>(0.0);
    var wsum = 0.0;
    for (var j = -r; j <= r + 1; j = j + 1) {
        let wy = select(cubic_w(f32(j) - f.y), lanczos_w(f32(j) - f.y), lanczos);
        for (var k = -r; k <= r + 1; k = k + 1) {
            let w = wy * select(cubic_w(f32(k) - f.x), lanczos_w(f32(k) - f.x), lanczos);
            let s = texel(vec2<i32>(base) + vec2<i32>(k, j));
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

/// An encoder plus wgpu views of its shared canvas slots.
#[cfg(windows)]
struct AttachedEncoder {
    /// The Ferrous Link it belongs to; `None` for an output (recording, stream, replay, camera),
    /// which a Link change never removes.
    tag: Option<u64>,
    enc: ferrous_nvenc::encoder::GpuEncoder,
    slots: Vec<wgpu::Texture>,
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
                ferrous_nvenc::encoder::GpuEncoder::new(hal.raw_device(), config, sink)?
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
            self.encoders.push(AttachedEncoder { tag, enc, slots });
            Ok(stats)
        }
        #[cfg(not(windows))]
        {
            let _ = (tag, config, sink);
            anyhow::bail!("in-process hardware encoding is only available on Windows")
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
    padded_row: u32,
    nv12: Option<Nv12Pass>,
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
    /// NV12 conversion passes timed so far this frame.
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
    /// Also draw a preview-sized RGBA copy of this width and read only that back (see
    /// `set_preview_width`); the UI preview then needs no full-size BGRA and no CPU downscale.
    preview_width: Option<u32>,
    preview_pass: Option<PreviewPass>,
    /// A separate preview pass for auxiliary pictures (multiview thumbs, a source projector, a
    /// studio preview, a Link's scene): its own texture and read-back, so it never changes the
    /// program preview's texture, size or generation.
    aux_preview: Option<AuxPreviewPass>,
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
    nv12_pool: Vec<Arc<Vec<u8>>>,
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
                planes: None,
                done: Arc::new(AtomicUsize::new(0)),
                expect: 0,
                has_nv12: false,
                nv12_jfif: false,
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
            nv12: None,
            width,
            height,
            cache: HashMap::new(),
            shared: HashMap::new(),
            #[cfg(windows)]
            fences: HashMap::new(),
            held: [Vec::new(), Vec::new()],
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
            preview_width: None,
            preview_pass: None,
            aux_preview: None,
            last_preview: None,
            on_window,
            preview_generation: 0,
            preview_drawn: false,
            nv12_pool: Vec::new(),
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
    /// (None when nothing new, no timestamp support, or timings off).
    pub fn take_perf_ms(&mut self) -> (Option<f32>, Option<f32>) {
        (self.perf_pass_ms.take(), self.perf_yuv_ms.take())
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

    fn texture_for(&mut self, frame: &VideoFrame, hold: bool) -> usize {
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
            if hold {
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
                        // The quad covers the whole target, so there is nothing to clear first.
                        load: OVERWRITE,
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: match &self.timing {
                    Some((qs, ..)) if self.yuv_timed_now < YUV_TIMED => {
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
        if self.timing.is_some() && self.yuv_timed_now < YUV_TIMED {
            self.yuv_timed_now += 1;
        }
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
        let groups = self.prepare(layers, true);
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
        let groups = self.prepare(layers, false);
        self.record(&groups, slot, nv12);
        self.collect(slot, buf)
    }

    /// Composes `layers` for an auxiliary picture and reads back only a preview-sized RGBA copy of
    /// it (multiview thumbs, a source projector). Like [`GpuCompositor::compose_auxiliary`], it
    /// leaves the program frame in flight alone (its read-back slot is never touched, nor drained)
    /// and it leaves the program preview pass, texture and generation alone.
    ///
    /// The canvas is drawn into the compositor's target, then the auxiliary preview pass draws
    /// `out_size` from it. `crop`, when given, is `(x, y, width, height)` in canvas pixels and is
    /// sampled into the whole output: the caller asks for the aspect it wants, and no letterbox is
    /// added here. Without a crop the whole canvas is scaled. The returned bytes are RGBA8 and
    /// exactly `out_size`; the frame carries the canvas size but no CPU pixels (only the preview is
    /// read back).
    pub fn compose_auxiliary_preview(
        &mut self,
        layers: &[Layer<'_>],
        out_size: (u32, u32),
        crop: Option<(u32, u32, u32, u32)>,
    ) -> (VideoFrame, Vec<u8>, (u32, u32)) {
        let (ow, oh) = (out_size.0.max(1), out_size.1.max(1));
        // Same auxiliary rule as `compose_auxiliary`: neither `collect` nor `drain` runs on the
        // program's slot, and `pending` is left as it was.
        let groups = self.prepare(layers, false);
        let view = self.target_view.clone();
        let mut enc = self.device.create_command_encoder(&Default::default());
        {
            let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("auxiliary composite"),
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
            for (i, (bg, blend)) in groups.iter().enumerate() {
                if *blend != current {
                    pass.set_pipeline(&self.pipelines[*blend]);
                    current = *blend;
                }
                pass.set_bind_group(0, bg, &[(i as u64 * self.ubo_stride) as u32]);
                pass.draw(0..4, 0..1);
            }
        }
        if self
            .aux_preview
            .as_ref()
            .is_none_or(|p| (p.w, p.h) != (ow, oh))
        {
            self.aux_preview = Some(AuxPreviewPass::new(&self.device, &self.target, ow, oh));
        }
        let params = preview_crop_uv(self.width, self.height, crop);
        let pass = self.aux_preview.as_ref().expect("made above");
        self.queue
            .write_buffer(&pass.params, 0, bytemuck::bytes_of(&params));
        pass.encode(&mut enc);
        let sub = self.queue.submit([enc.finish()]);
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
        let groups = self.prepare(layers, true);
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

    /// Uploads sources and builds one bind group per drawn layer. `hold_frames` keeps the shared
    /// capture textures of this composition alive for another frame (the program picture is read
    /// back a frame late); an auxiliary composition waits for its own result, so it needs no hold.
    fn prepare(
        &mut self,
        layers: &[Layer<'_>],
        hold_frames: bool,
    ) -> Vec<(wgpu::BindGroup, usize)> {
        self.frames += 1;
        self.yuv_timed_now = 0;
        if hold_frames {
            self.held.swap(0, 1);
            self.held[0].clear();
        }
        let frames = self.frames;
        self.shared.retain(|_, t| frames - t.last_used < 240);
        #[cfg(windows)]
        self.fences.retain(|_, (_, used)| frames - *used < 240);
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
                    _ => self.texture_for(l.frame, hold_frames),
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
                src: [tw, th, 0.0, 0.0],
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
            bind_groups.push((bg, t.blend as usize));
        }
        if !staged.is_empty() {
            self.queue.write_buffer(&self.ubo, 0, &staged);
        }
        // Only what this frame drew is kept, so a bind group never holds on to a retired texture.
        self.layer_binds.retain(|_, (_, used)| *used == frames);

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
        }

        bind_groups
    }

    /// Whether the NV12 passes are ready (the canvas needs even sides).
    fn ensure_nv12(&mut self) -> bool {
        if let Some(p) = &self.nv12 {
            if p.jfif != self.nv12_jfif {
                // Other colour formula, same sizes: the slots' buffers stay.
                self.nv12 = Some(Nv12Pass::new(
                    &self.device,
                    &self.target,
                    self.width,
                    self.height,
                    self.nv12_jfif,
                ));
            }
            return true;
        }
        let (w, h) = (self.width, self.height);
        if !w.is_multiple_of(2) || !h.is_multiple_of(2) || w < 2 || h < 2 {
            return false;
        }
        let pass = Nv12Pass::new(&self.device, &self.target, w, h, self.nv12_jfif);
        for s in &mut self.slots {
            s.planes = Some((
                map_buffer(&self.device, "nv12 y", (pass.y_row * h) as u64),
                map_buffer(&self.device, "nv12 uv", (pass.uv_row * (h / 2)) as u64),
            ));
        }
        self.nv12 = Some(pass);
        true
    }

    /// Draws the layers into the canvas and queues the copies into `slot`.
    fn record(&mut self, groups: &[(wgpu::BindGroup, usize)], slot: usize, want_nv12: bool) {
        let nv12 = want_nv12 && self.ensure_nv12();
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
        if nv12 {
            if let (Some(n), Some((yb, uvb))) = (&self.nv12, &s.planes) {
                n.encode(&mut enc, yb, uvb, w, h);
            }
        }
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
        }
        if let (Some((qs, resolve, _)), Some(ts)) = (&self.timing, &self.slots[slot].ts) {
            enc.resolve_query_set(qs, 0..2, resolve, 0);
            enc.copy_buffer_to_buffer(resolve, 0, ts, 0, 16);
            let n = self.yuv_timed_now;
            if n > 0 {
                enc.resolve_query_set(qs, 2..2 + 2 * n, resolve, YUV_TS_OFFSET);
                enc.copy_buffer_to_buffer(resolve, YUV_TS_OFFSET, ts, 16, u64::from(16 * n));
            }
        }
        self.slots[slot].yuv_timed = self.yuv_timed_now;
        #[cfg(windows)]
        let fed = self.feed_encoders(&mut enc);
        let sub = self.queue.submit([enc.finish()]);
        #[cfg(windows)]
        for (k, p, pts) in fed {
            self.encoders[k].enc.submitted(p, pts);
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
        }
        if preview.is_some() {
            if let Some((b, ..)) = &s.preview {
                map(b);
            }
        }
        if self.timing.is_some() {
            if let Some(ts) = &s.ts {
                map(ts);
            }
        }
        if nv12 {
            if let Some((yb, uvb)) = &s.planes {
                map(yb);
                map(uvb);
            }
        }
        s.expect = expect;
        s.has_nv12 = nv12;
        s.nv12_jfif = nv12 && self.nv12.as_ref().is_some_and(|p| p.jfif);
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

    fn unmap_slot(&self, slot: usize) {
        let s = &self.slots[slot];
        if s.has_bgra {
            s.bgra.unmap();
        }
        if let (true, Some((b, ..))) = (s.has_preview, &s.preview) {
            b.unmap();
        }
        if let (true, Some(t)) = (s.has_ts, &s.ts) {
            t.unmap();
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
        let nv12_buf = self.slots[slot]
            .has_nv12
            .then(|| self.nv12_buffer(self.width as usize * self.height as usize * 3 / 2));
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
            let (w, h) = (self.width as usize, self.height as usize);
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
    /// Read-back buffer for the preview-sized copy (width, height, padded row), and whether this
    /// slot's submission filled it.
    preview: Option<(wgpu::Buffer, u32, u32, u32)>,
    has_preview: bool,
    /// The timestamp buffer was mapped for this submission (timings may have been turned off since).
    has_ts: bool,
    sub: Option<wgpu::SubmissionIndex>,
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

/// A `(x, y, width, height)` crop in canvas pixels as normalized (u0, v0, u1, v1) for the
/// auxiliary preview shader. An empty or invalid crop falls back to the whole canvas.
fn preview_crop_uv(w: u32, h: u32, crop: Option<(u32, u32, u32, u32)>) -> [f32; 4] {
    let (w, h) = (w.max(1), h.max(1));
    let (x, y, cw, ch) = crop.unwrap_or((0, 0, w, h));
    let x0 = x.min(w);
    let y0 = y.min(h);
    let x1 = x0.saturating_add(cw).min(w);
    let y1 = y0.saturating_add(ch).min(h);
    if x1 <= x0 || y1 <= y0 {
        return [0.0, 0.0, 1.0, 1.0];
    }
    [
        x0 as f32 / w as f32,
        y0 as f32 / h as f32,
        x1 as f32 / w as f32,
        y1 as f32 / h as f32,
    ]
}

/// Draws a cropped, downscaled RGBA copy of the canvas into its own texture and read-back buffer.
/// It is separate from [`PreviewPass`] so an auxiliary picture never changes the program preview's
/// texture, size or generation; the params buffer holds the normalized source crop.
struct AuxPreviewPass {
    w: u32,
    h: u32,
    tex: wgpu::Texture,
    view: wgpu::TextureView,
    pipe: wgpu::RenderPipeline,
    bind: wgpu::BindGroup,
    /// (u0, v0, u1, v1) of the source to sample, rewritten before each composition.
    params: wgpu::Buffer,
    /// Padded RGBA read-back for this output size, reused between compositions.
    buf: wgpu::Buffer,
    row: u32,
}

const AUX_PREVIEW_SHADER: &str = r#"
struct Params { crop: vec4<f32> };
@group(0) @binding(0) var<uniform> p: Params;
@group(0) @binding(1) var src: texture_2d<f32>;
@group(0) @binding(2) var samp: sampler;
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
    // The requested crop mapped onto the whole output (the caller chose the aspect it wants).
    let uv = vec2<f32>(
        mix(p.crop.x, p.crop.z, v.uv.x),
        mix(p.crop.y, p.crop.w, v.uv.y),
    );
    // Output pixel size in source texels, from the screen-space derivative of uv.
    let step = vec2<f32>(dpdx(uv.x), dpdy(uv.y)) * src_size;
    let n = vec2<i32>(clamp(ceil(abs(step)), vec2<f32>(1.0), vec2<f32>(4.0)));
    var acc = vec4<f32>(0.0);
    for (var j = 0; j < n.y; j++) {
        for (var i = 0; i < n.x; i++) {
            let off = (vec2<f32>(f32(i), f32(j)) + 0.5) / vec2<f32>(n) - 0.5;
            acc += textureSampleLevel(src, samp, uv + off * abs(step) / src_size, 0.0);
        }
    }
    let c = acc / f32(n.x * n.y);
    return vec4<f32>(c.rgb, 1.0);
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
                        min_binding_size: wgpu::BufferSize::new(16),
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
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let params = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("auxiliary preview params"),
            size: 16,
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
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::Sampler(&sampler),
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

    /// Waits for `sub` and returns the preview rows without the copy alignment padding, in RGBA.
    fn read(&self, device: &wgpu::Device, sub: wgpu::SubmissionIndex) -> Vec<u8> {
        let done = Arc::new(AtomicUsize::new(0));
        let flag = done.clone();
        self.buf.slice(..).map_async(wgpu::MapMode::Read, move |_| {
            flag.fetch_add(1, Ordering::SeqCst);
        });
        let deadline = std::time::Instant::now() + GPU_WAIT_LIMIT;
        let _ = device.poll(wgpu::PollType::Wait {
            submission_index: Some(sub),
            timeout: Some(GPU_WAIT_LIMIT),
        });
        while done.load(Ordering::SeqCst) == 0 {
            let left = deadline.saturating_duration_since(std::time::Instant::now());
            if left.is_zero()
                || device
                    .poll(wgpu::PollType::Wait {
                        submission_index: None,
                        timeout: Some(left),
                    })
                    .is_err()
            {
                break;
            }
        }
        let line = self.w as usize * 4;
        let mut rgba = vec![0u8; line * self.h as usize];
        if done.load(Ordering::SeqCst) > 0 {
            if let Ok(m) = self.buf.slice(..).get_mapped_range() {
                for y in 0..self.h as usize {
                    let at = y * self.row as usize;
                    if at + line <= m.len() {
                        rgba[y * line..][..line].copy_from_slice(&m[at..at + line]);
                    }
                }
            }
        }
        self.buf.unmap();
        rgba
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
struct Nv12Pass {
    y_tex: wgpu::Texture,
    uv_tex: wgpu::Texture,
    y_view: wgpu::TextureView,
    uv_view: wgpu::TextureView,
    y_pipe: wgpu::RenderPipeline,
    uv_pipe: wgpu::RenderPipeline,
    bind: wgpu::BindGroup,
    y_row: u32,
    uv_row: u32,
    /// JPEG's YCbCr instead of video's.
    jfif: bool,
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
    fn new(device: &wgpu::Device, target: &wgpu::Texture, w: u32, h: u32, jfif: bool) -> Self {
        let align = wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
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
            y_pipe: pipe("fs_y", wgpu::TextureFormat::R8Unorm),
            uv_pipe: pipe("fs_uv", wgpu::TextureFormat::Rg8Unorm),
            y_tex,
            uv_tex,
            bind,
            y_row: w.div_ceil(align) * align,
            uv_row: w.div_ceil(align) * align,
            jfif,
        }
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
                        // The quad covers the whole target, so there is nothing to clear first.
                        load: OVERWRITE,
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

    /// A smooth, deterministic full-canvas picture: downsample differences are differences of
    /// sampling position, not of content that falls between samples.
    fn smooth(w: u32, h: u32) -> VideoFrame {
        let mut data = vec![0u8; (w as usize * h as usize * 4) as usize];
        for (y, row) in data.chunks_exact_mut(w as usize * 4).enumerate() {
            for (x, px) in row.chunks_exact_mut(4).enumerate() {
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
        if n % 2 == 0 {
            (samples[n / 2 - 1] + samples[n / 2]) / 2.0
        } else {
            samples[n / 2]
        }
    }

    /// The auxiliary preview at 360 wide must be the same picture as the CPU's `preview_rgba` of
    /// the composed 1440p frame, within the usual preview sampling tolerance.
    #[test]
    fn auxiliary_preview_matches_the_cpu_preview() {
        let (w, h) = (2560, 1440);
        let Some(mut g) = gpu(w, h) else { return };
        let frame = smooth(w, h);
        let layers = [layer(&frame)];
        let composed = g.compose_into(&layers, Vec::new(), false);
        let (pw, ph, want) = crate::preview_rgba(&composed, 360);
        let (_frame, got, (gw, gh)) = g.compose_auxiliary_preview(&layers, (pw, ph), None);
        assert_eq!((gw, gh), (pw, ph), "wrong output dimensions");
        assert_eq!(got.len(), want.len(), "wrong RGBA length");
        let worst = got
            .iter()
            .zip(&want)
            .map(|(a, b)| (*a as i32 - *b as i32).abs())
            .max()
            .unwrap_or(0);
        assert!(
            worst <= 4,
            "auxiliary preview differs from preview_rgba by {worst}"
        );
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
}
