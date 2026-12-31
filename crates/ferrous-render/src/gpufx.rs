//! GPU video filters: each [`GpuFilter`] is one full-screen pass from a layer's texture into the next,
//! so a filtered source never leaves the GPU. The maths mirrors the CPU filters in `filters.rs`
//! (the CPU versions are the reference the tests compare against).

use std::collections::HashMap;
use std::sync::Arc;

use bytemuck::Zeroable;
use wgpu::util::DeviceExt;

use crate::filters::GpuFilter;
use crate::matte::Mask;

/// Longest built-in chain fused into one pass (keep in sync with `array<Op, 8>` in [`SHADER`]).
/// Longer chains are split into chunks; a scroll is a barrier (it changes which source pixel each
/// output pixel reads, so it cannot join a pointwise run).
const MAX_FUSED: usize = 8;

const SHADER: &str = r#"
struct Op {
    ints: vec4<i32>,   // x = kind, y/z = scroll offset, w = LUT size
    f0: vec4<f32>,
    f1: vec4<f32>,
    m0: vec4<f32>,
    m1: vec4<f32>,
    m2: vec4<f32>,
};
struct P {
    count: vec4<u32>,  // x = ops in this pass
    ops: array<Op, 8>,
};
@group(0) @binding(0) var<storage, read> p: P;
@group(0) @binding(1) var src: texture_2d<f32>;
@group(0) @binding(2) var lut: texture_3d<f32>;
@group(0) @binding(3) var mask: texture_2d<f32>;

@vertex
fn vs(@builtin(vertex_index) i: u32) -> @builtin(position) vec4<f32> {
    let x = f32((i << 1u) & 2u);
    let y = f32(i & 2u);
    return vec4<f32>(x * 2.0 - 1.0, 1.0 - y * 2.0, 0.0, 1.0);
}

fn luma(c: vec3<f32>) -> f32 { return 0.2126 * c.r + 0.7152 * c.g + 0.0722 * c.b; }

// One intermediate is an 8-bit BGRA target, so a fused chain must round after each op exactly like
// the separate passes do. D3D float -> UNORM rounds half up (`floor(x * 255 + 0.5)`); WGSL's
// `round()` differs on ties, which left nine bytes one level off in the parity test. Without the
// quantisation a three-filter chain drifts from the per-pass result.
fn q8(v: vec4<f32>) -> vec4<f32> {
    return floor(clamp(v, vec4<f32>(0.0), vec4<f32>(1.0)) * 255.0 + 0.5) / 255.0;
}

fn lut_at(r: i32, g: i32, b: i32) -> vec3<f32> { return textureLoad(lut, vec3<i32>(r, g, b), 0).rgb; }

fn lut_sample(c: vec3<f32>, op: Op) -> vec3<f32> {
    let n = op.ints.w - 1;
    let x = clamp(c, vec3<f32>(0.0), vec3<f32>(1.0)) * f32(n);
    let i = min(vec3<i32>(floor(x)), vec3<i32>(n - 1));
    let f = x - vec3<f32>(i);
    let c00 = mix(lut_at(i.x, i.y, i.z), lut_at(i.x + 1, i.y, i.z), f.x);
    let c10 = mix(lut_at(i.x, i.y + 1, i.z), lut_at(i.x + 1, i.y + 1, i.z), f.x);
    let c01 = mix(lut_at(i.x, i.y, i.z + 1), lut_at(i.x + 1, i.y, i.z + 1), f.x);
    let c11 = mix(lut_at(i.x, i.y + 1, i.z + 1), lut_at(i.x + 1, i.y + 1, i.z + 1), f.x);
    return mix(mix(c00, c10, f.y), mix(c01, c11, f.y), f.z);
}

fn mask_at(x: i32, y: i32) -> f32 { return textureLoad(mask, vec2<i32>(x, y), 0).r; }

@fragment
fn fs(@builtin(position) frag: vec4<f32>) -> @location(0) vec4<f32> {
    let ip = vec2<i32>(frag.xy);
    let dims = vec2<i32>(textureDimensions(src));
    var px = textureLoad(src, ip, 0);
    for (var i: u32 = 0u; i < p.count.x; i = i + 1u) {
        let op = p.ops[i];
        let kind = op.ints.x;
        if (kind == 0) {
            // Chroma key (OBS's maths): distance in the Cb/Cr plane from the key colour.
            let y = luma(px.rgb);
            let cb = (px.b - y) / 1.8556;
            let cr = (px.r - y) / 1.5748;
            let base = length(vec2<f32>(cb - op.f0.x, cr - op.f0.y)) - op.f0.z;
            let alpha = pow(clamp(base / op.f0.w, 0.0, 1.0), 1.5);
            let spill = pow(clamp(base / op.f1.x, 0.0, 1.0), 1.5);
            let grey = clamp(y, 0.0, 1.0);
            px = q8(vec4<f32>(grey + (px.rgb - vec3<f32>(grey)) * spill, px.a * alpha));
        } else if (kind == 1) {
            // Colour correction: tone curve, hue rotation, saturation, opacity.
            var v = pow(px.rgb, vec3<f32>(op.f0.x));
            v = clamp((v - vec3<f32>(0.5)) * op.f0.y + vec3<f32>(0.5 + op.f0.z), vec3<f32>(0.0), vec3<f32>(1.0));
            if (op.f1.y < 0.5) {
                v = vec3<f32>(dot(op.m0.xyz, v), dot(op.m1.xyz, v), dot(op.m2.xyz, v));
            }
            let y = luma(v);
            v = clamp(vec3<f32>(y) + (v - vec3<f32>(y)) * op.f0.w, vec3<f32>(0.0), vec3<f32>(1.0));
            px = q8(vec4<f32>(v, px.a * clamp(op.f1.x, 0.0, 1.0)));
        } else if (kind == 2) {
            // Scroll with wrap-around. Always alone in its pass (see `MAX_FUSED`).
            let s = vec2<i32>((ip.x - op.ints.y) % dims.x + dims.x, (ip.y - op.ints.z) % dims.y + dims.y) % dims;
            px = textureLoad(src, s, 0);
        } else if (kind == 3) {
            let o = lut_sample(px.rgb, op);
            let v = clamp(px.rgb + (o - px.rgb) * op.f0.x, vec3<f32>(0.0), vec3<f32>(1.0));
            px = q8(vec4<f32>(v, px.a));
        } else if (kind == 5) {
            px = q8(vec4<f32>(vec3<f32>(1.0) - px.rgb, px.a));
        } else if (kind == 6) {
            // Unsharp mask: centre pushed away from the 3x3 average (edges clamped).
            var sum = vec3<f32>(0.0);
            for (var dy: i32 = -1; dy <= 1; dy = dy + 1) {
                for (var dx: i32 = -1; dx <= 1; dx = dx + 1) {
                    let s = vec2<i32>(clamp(ip.x + dx, 0, dims.x - 1), clamp(ip.y + dy, 0, dims.y - 1));
                    sum = sum + textureLoad(src, s, 0).rgb;
                }
            }
            px = q8(vec4<f32>(px.rgb + op.f0.x * (px.rgb - sum / 9.0), px.a));
        } else {
            // Person mask, upsampled bilinearly, sharpened around a threshold.
            let size = f32(textureDimensions(mask).x);
            let hi_i = i32(size) - 1;
            let fx = clamp((f32(ip.x) + 0.5) / f32(dims.x) * size - 0.5, 0.0, size - 1.0);
            let fy = clamp((f32(ip.y) + 0.5) / f32(dims.y) * size - 0.5, 0.0, size - 1.0);
            let x0 = i32(floor(fx));
            let y0 = i32(floor(fy));
            let x1 = min(x0 + 1, hi_i);
            let y1 = min(y0 + 1, hi_i);
            let tx = fx - f32(x0);
            let ty = fy - f32(y0);
            let top = mix(mask_at(x0, y0), mask_at(x1, y0), tx);
            let bot = mix(mask_at(x0, y1), mask_at(x1, y1), tx);
            let t = clamp((mix(top, bot, ty) - op.f0.x) / (op.f0.y - op.f0.x), 0.0, 1.0);
            let m = t * t * (3.0 - 2.0 * t);
            px = q8(vec4<f32>(px.rgb, px.a * m));
        }
    }
    return px;
}
"#;

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct Params {
    ints: [i32; 4],
    f0: [f32; 4],
    f1: [f32; 4],
    m0: [f32; 4],
    m1: [f32; 4],
    m2: [f32; 4],
}

/// The ops fused into one pass plus the count. The array stride of [`Params`] is already 16-byte
/// aligned (six `vec4`s), so the Rust layout matches WGSL's storage-buffer layout exactly.
#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct FusedParams {
    count: [u32; 4],
    ops: [Params; MAX_FUSED],
}

impl FusedParams {
    fn new(ops: &[Params]) -> Self {
        debug_assert!(ops.len() <= MAX_FUSED);
        let mut p = Self::zeroed();
        p.count[0] = ops.len() as u32;
        p.ops[..ops.len()].copy_from_slice(ops);
        p
    }
}

type Target = ((u32, u32), wgpu::Texture, wgpu::TextureView);

/// How many intermediate targets the filter pool may keep between frames, and their total byte
/// budget (AUDIT-VRAM V3). The count alone is a size trap: 12 targets of a 4K layer are 398 MB, so
/// the pool is also capped at 160 MiB - 12 x 1080p (99.5 MB) fits unchanged, 4K keeps 4 (132 MB).
/// A frame that needs more targets than that still gets them; it just does not *keep* them.
const FX_TARGETS: usize = 12;
const FX_TARGET_BYTES: u64 = 160 << 20;

/// The textures a filter bind group binds. The group's parameters live behind a dynamic offset in
/// one shared buffer, so this is the whole identity of a bind group: a group whose textures did not
/// change keeps its bind group across frames (R4 of `AUDIT-RENDER-PIPELINE.md`).
#[derive(PartialEq, Eq, Hash)]
struct BindKey {
    src: wgpu::TextureView,
    lut: wgpu::TextureView,
    mask: wgpu::TextureView,
}

/// Filter pipeline plus the textures it needs.
pub(crate) struct Fx {
    pipeline: wgpu::RenderPipeline,
    layout: wgpu::BindGroupLayout,
    dummy_lut: wgpu::TextureView,
    dummy_mask: wgpu::TextureView,
    /// Uploaded LUTs by identity; kept while some layer still uses them.
    luts: HashMap<usize, (Arc<crate::filters::Lut3d>, wgpu::TextureView)>,
    /// The uploaded mask, by identity: two models' version counters both start at 1, so a version
    /// key alone would hand one layer another's mask.
    mask: Option<(Arc<Mask>, wgpu::TextureView)>,
    /// Intermediate targets, free for reuse.
    free: Vec<Target>,
    /// Targets handed out for the frame being prepared; they go back to `free` on the next frame.
    used: Vec<Target>,
    /// B5: fuse consecutive pointwise filters into one pass. The compositor keeps this in sync with
    /// its own `fx_fusion` (so `FERROUS_NO_FILTER_FUSION=1` gives the per-pass reference).
    fusion: bool,
    /// The fused parameters of every group in the frame, one aligned slot each, bound through a
    /// dynamic offset. Created once and grown on demand: a steady frame allocates nothing.
    params: Option<wgpu::Buffer>,
    params_stride: u64,
    params_slots: usize,
    /// This frame's staged parameters and the bytes last sent, compared to skip an unchanged write.
    params_staged: Vec<u8>,
    params_sent: Vec<u8>,
    /// Slot the next group's parameters go in; reset by [`Fx::begin_frame`].
    params_slot: usize,
    /// Bind groups by their textures, kept while a frame still uses them.
    binds: HashMap<BindKey, wgpu::BindGroup>,
    binds_used: Vec<BindKey>,
    /// Per-frame resource counts for the pipeline stats (drained by the compositor).
    buffers_created: u64,
    bind_groups_created: u64,
    param_writes: u64,
}

/// `v` rounded up to `align` (the dynamic-offset alignment storage bindings need).
fn align_up(v: u64, align: u64) -> u64 {
    let align = align.max(1);
    v.div_ceil(align) * align
}

fn target_usage() -> wgpu::TextureUsages {
    wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING
}

impl Fx {
    pub(crate) fn new(device: &wgpu::Device, queue: &wgpu::Queue, fusion: bool) -> Self {
        let entry = |binding: u32, ty: wgpu::BindingType| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty,
            count: None,
        };
        let tex = |dim: wgpu::TextureViewDimension| wgpu::BindingType::Texture {
            sample_type: wgpu::TextureSampleType::Float { filterable: false },
            view_dimension: dim,
            multisampled: false,
        };
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("fx"),
            entries: &[
                entry(
                    0,
                    wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Storage { read_only: true },
                        // R4: the parameters of every group in the frame share one buffer, one
                        // aligned slot each; the draw supplies the offset.
                        has_dynamic_offset: true,
                        min_binding_size: wgpu::BufferSize::new(
                            std::mem::size_of::<FusedParams>() as u64
                        ),
                    },
                ),
                entry(1, tex(wgpu::TextureViewDimension::D2)),
                entry(2, tex(wgpu::TextureViewDimension::D3)),
                entry(3, tex(wgpu::TextureViewDimension::D2)),
            ],
        });
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("fx"),
            source: wgpu::ShaderSource::Wgsl(SHADER.into()),
        });
        let pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("fx"),
            bind_group_layouts: &[Some(&layout)],
            ..Default::default()
        });
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("fx"),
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
            primitive: Default::default(),
            depth_stencil: None,
            multisample: Default::default(),
            multiview_mask: None,
            cache: None,
        });
        let make = |dim: wgpu::TextureDimension,
                    format: wgpu::TextureFormat,
                    w: u32,
                    h: u32,
                    d: u32,
                    data: &[u8]| {
            let t = device.create_texture_with_data(
                queue,
                &wgpu::TextureDescriptor {
                    label: Some("fx dummy"),
                    size: wgpu::Extent3d {
                        width: w,
                        height: h,
                        depth_or_array_layers: d,
                    },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: dim,
                    format,
                    usage: wgpu::TextureUsages::TEXTURE_BINDING,
                    view_formats: &[],
                    texture_binding_view_dimension: None,
                },
                wgpu::util::TextureDataOrder::LayerMajor,
                data,
            );
            t.create_view(&Default::default())
        };
        Self {
            pipeline,
            layout,
            dummy_lut: make(
                wgpu::TextureDimension::D3,
                wgpu::TextureFormat::Rgba32Float,
                1,
                1,
                1,
                &[0u8; 16],
            ),
            dummy_mask: make(
                wgpu::TextureDimension::D2,
                wgpu::TextureFormat::R32Float,
                1,
                1,
                1,
                &[0u8; 4],
            ),
            luts: HashMap::new(),
            mask: None,
            free: Vec::new(),
            used: Vec::new(),
            fusion,
            params: None,
            params_stride: align_up(
                std::mem::size_of::<FusedParams>() as u64,
                u64::from(device.limits().min_storage_buffer_offset_alignment),
            ),
            params_slots: 0,
            params_staged: Vec::new(),
            params_sent: Vec::new(),
            params_slot: 0,
            binds: HashMap::new(),
            binds_used: Vec::new(),
            buffers_created: 0,
            bind_groups_created: 0,
            param_writes: 0,
        }
    }

    /// Enables or disables filter fusion for the next [`Fx::run`].
    pub(crate) fn set_fusion(&mut self, on: bool) {
        self.fusion = on;
    }

    /// Bytes the filter pool owns: its free and in-use intermediate targets, plus the shared
    /// parameter buffer (R9). LUT 3D textures are not counted. This is what the compositor's VRAM
    /// gauge was missing whenever a filter ran.
    pub(crate) fn vram_bytes(&self) -> u64 {
        self.free
            .iter()
            .chain(self.used.iter())
            .map(|(size, ..)| u64::from(size.0) * u64::from(size.1) * 4)
            .sum::<u64>()
            + self.params.as_ref().map_or(0, |b| b.size())
    }

    /// Call once per frame before any [`Fx::run`]: last frame's targets are free again, and LUTs
    /// no longer in use are dropped.
    pub(crate) fn begin_frame(&mut self, live_luts: &[usize]) {
        self.free.append(&mut self.used);
        // The count cap alone was a size trap (AUDIT-VRAM V3): 12 targets of *whatever size* the
        // layers are - 12 x 4K = 398 MB. Keep both caps; evict the largest first so the pool follows
        // the size the scene actually uses.
        let target_bytes = |t: &Target| u64::from(t.0 .0) * u64::from(t.0 .1) * 4;
        let mut total: u64 = self.free.iter().map(target_bytes).sum();
        while total > FX_TARGET_BYTES || self.free.len() > FX_TARGETS {
            let Some(i) = self
                .free
                .iter()
                .enumerate()
                .max_by_key(|(_, t)| target_bytes(t))
                .map(|(i, _)| i)
            else {
                break;
            };
            total -= target_bytes(&self.free[i]);
            self.free.swap_remove(i);
        }
        self.luts.retain(|k, _| live_luts.contains(k));
        // R4: this frame's parameters start at slot 0; `finish_frame` drops the bind groups it did
        // not use.
        self.params_slot = 0;
    }

    fn target(
        &mut self,
        device: &wgpu::Device,
        size: (u32, u32),
    ) -> (wgpu::Texture, wgpu::TextureView) {
        if let Some(i) = self.free.iter().position(|t| t.0 == size) {
            let (s, t, v) = self.free.swap_remove(i);
            self.used.push((s, t.clone(), v.clone()));
            return (t, v);
        }
        let t = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("fx target"),
            size: wgpu::Extent3d {
                width: size.0,
                height: size.1,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Bgra8Unorm,
            usage: target_usage(),
            view_formats: &[],
            texture_binding_view_dimension: None,
        });
        let v = t.create_view(&Default::default());
        self.used.push((size, t.clone(), v.clone()));
        (t, v)
    }

    fn lut_view(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        lut: &Arc<crate::filters::Lut3d>,
    ) -> wgpu::TextureView {
        let key = Arc::as_ptr(lut) as usize;
        if let Some((_, v)) = self.luts.get(&key) {
            return v.clone();
        }
        let n = lut.size() as u32;
        let mut texels = Vec::with_capacity(lut.entries().len() * 4);
        for e in lut.entries() {
            texels.extend_from_slice(&[e[0], e[1], e[2], 1.0]);
        }
        let t = device.create_texture_with_data(
            queue,
            &wgpu::TextureDescriptor {
                label: Some("fx lut"),
                size: wgpu::Extent3d {
                    width: n,
                    height: n,
                    depth_or_array_layers: n,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D3,
                format: wgpu::TextureFormat::Rgba32Float,
                usage: wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
                texture_binding_view_dimension: None,
            },
            wgpu::util::TextureDataOrder::LayerMajor,
            bytemuck::cast_slice(&texels),
        );
        let v = t.create_view(&Default::default());
        self.luts.insert(key, (lut.clone(), v.clone()));
        v
    }

    fn mask_view(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        mask: &Arc<Mask>,
    ) -> wgpu::TextureView {
        if let Some((held, view)) = &self.mask {
            if Arc::ptr_eq(held, mask) {
                return view.clone();
            }
        }
        let n = ferrous_matte::SIZE as u32;
        let t = device.create_texture_with_data(
            queue,
            &wgpu::TextureDescriptor {
                label: Some("fx mask"),
                size: wgpu::Extent3d {
                    width: n,
                    height: n,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::R32Float,
                usage: wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
                texture_binding_view_dimension: None,
            },
            wgpu::util::TextureDataOrder::LayerMajor,
            bytemuck::cast_slice(&mask.cells),
        );
        let view = t.create_view(&Default::default());
        self.mask = Some((mask.clone(), view.clone()));
        view
    }

    fn params(op: &GpuFilter, size: (u32, u32)) -> Params {
        let mut p = Params::zeroed();
        match op {
            GpuFilter::ChromaKey {
                key_rgb,
                similarity,
                smoothness,
                spill,
            } => {
                let k = key_rgb.map(|v| v as f32 / 255.0);
                let y = 0.2126 * k[0] + 0.7152 * k[1] + 0.0722 * k[2];
                p.ints[0] = 0;
                p.f0 = [
                    (k[2] - y) / 1.8556,
                    (k[0] - y) / 1.5748,
                    *similarity as f32 / 1000.0,
                    (*smoothness as f32 / 1000.0).max(0.001),
                ];
                p.f1[0] = (*spill as f32 / 1000.0).max(0.001);
            }
            GpuFilter::ColorCorrection {
                gamma,
                contrast,
                brightness,
                saturation,
                hue_shift,
                opacity,
            } => {
                p.ints[0] = 1;
                let g = if *gamma < 0.0 {
                    1.0 - gamma
                } else {
                    1.0 / (1.0 + gamma)
                };
                p.f0 = [g, contrast + 1.0, *brightness, saturation + 1.0];
                p.f1 = [
                    *opacity,
                    if hue_shift.abs() < 0.01 { 1.0 } else { 0.0 },
                    0.0,
                    0.0,
                ];
                let (sin, cos) = hue_shift.to_radians().sin_cos();
                let k = 1.0f32 / 3.0;
                let sq = k.sqrt();
                let (a, b, c) = (
                    cos + (1.0 - cos) * k,
                    k * (1.0 - cos) - sq * sin,
                    k * (1.0 - cos) + sq * sin,
                );
                p.m0 = [a, b, c, 0.0];
                p.m1 = [c, a, b, 0.0];
                p.m2 = [b, c, a, 0.0];
            }
            GpuFilter::Scroll { dx, dy } => {
                p.ints[0] = 2;
                p.ints[1] = if size.0 > 0 {
                    (dx.round() as i64).rem_euclid(size.0 as i64) as i32
                } else {
                    0
                };
                p.ints[2] = if size.1 > 0 {
                    (dy.round() as i64).rem_euclid(size.1 as i64) as i32
                } else {
                    0
                };
            }
            GpuFilter::Lut { lut, amount } => {
                p.ints[0] = 3;
                p.ints[3] = lut.size() as i32;
                p.f0[0] = amount.clamp(0.0, 1.0);
            }
            GpuFilter::Matte {
                threshold,
                softness,
                ..
            } => {
                p.ints[0] = 4;
                let soft = softness.max(0.01);
                p.f0 = [threshold - soft, threshold + soft, 0.0, 0.0];
            }
            GpuFilter::Invert => {
                p.ints[0] = 5;
            }
            GpuFilter::Sharpen { amount } => {
                p.ints[0] = 6;
                p.f0[0] = *amount;
            }
        }
        p
    }

    /// Splits `ops` into passes: consecutive pointwise filters fuse into one pass (B5), a scroll is
    /// its own pass, and identity steps are skipped entirely. A group may hold at most one LUT and
    /// one mask texture because the shader binds one of each per pass; a conflicting LUT/mask starts
    /// a new group, so a chain with several distinct LUTs still runs every op in order.
    fn groups<'a>(&self, ops: &'a [GpuFilter], size: (u32, u32)) -> Vec<Vec<&'a GpuFilter>> {
        let fuse = self.fusion;
        let mut groups: Vec<Vec<&GpuFilter>> = Vec::new();
        let mut cur: Vec<&GpuFilter> = Vec::new();
        let mut cur_lut: Option<usize> = None;
        let mut cur_mask: Option<usize> = None;
        for op in ops {
            if op.is_identity(size) {
                continue;
            }
            let lut = match op {
                GpuFilter::Lut { lut, .. } => Some(Arc::as_ptr(lut) as usize),
                _ => None,
            };
            // By identity, not version: two models' counters both start at 1, and a version key
            // would fuse two different masks into one group and bind the wrong one.
            let mask = match op {
                GpuFilter::Matte { mask, .. } => Some(Arc::as_ptr(mask) as usize),
                _ => None,
            };
            // A scroll changes which source pixel every output pixel reads, so it never joins a
            // pointwise run; sharpen reads neighbours, so it is a barrier too; a LUT/mask change
            // needs its own bind group; `MAX_FUSED` bounds the UBO.
            let barrier = matches!(op, GpuFilter::Scroll { .. } | GpuFilter::Sharpen { .. });
            let conflict = !fuse
                || barrier
                || cur.len() >= MAX_FUSED
                || lut.is_some_and(|k| cur_lut.is_some_and(|c| c != k))
                || mask.is_some_and(|v| cur_mask.is_some_and(|c| c != v));
            if conflict && !cur.is_empty() {
                groups.push(std::mem::take(&mut cur));
                cur_lut = None;
                cur_mask = None;
            }
            cur_lut = cur_lut.or(lut);
            cur_mask = cur_mask.or(mask);
            cur.push(op);
            if barrier || !fuse {
                groups.push(std::mem::take(&mut cur));
                cur_lut = None;
                cur_mask = None;
            }
        }
        if !cur.is_empty() {
            groups.push(cur);
        }
        groups
    }

    /// Whether `ops` changes a picture of `size` at all: a chain of steps that do nothing draws
    /// nothing, and [`Self::run`] hands the source back.
    pub(crate) fn draws(&self, ops: &[GpuFilter], size: (u32, u32)) -> bool {
        !self.groups(ops, size).is_empty()
    }

    /// A texture [`Self::run`] can finish into, for a caller that keeps the result.
    pub(crate) fn kept_target(device: &wgpu::Device, size: (u32, u32)) -> wgpu::TextureView {
        device
            .create_texture(&wgpu::TextureDescriptor {
                label: Some("filtered source"),
                size: wgpu::Extent3d {
                    width: size.0,
                    height: size.1,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Bgra8Unorm,
                usage: target_usage(),
                view_formats: &[],
                texture_binding_view_dimension: None,
            })
            .create_view(&Default::default())
    }

    /// Runs `ops` over `src` (size `size`), returning the final texture view and the number of
    /// passes actually drawn (fewer than `ops.len()` when steps are identity or fused). Each pass
    /// draws into a fresh or recycled target; the encoder is the caller's.
    ///
    /// The last pass draws into `into` when the caller wants to keep the result past this frame.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn run(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        src: &wgpu::TextureView,
        size: (u32, u32),
        ops: &[GpuFilter],
        into: Option<&wgpu::TextureView>,
    ) -> (wgpu::TextureView, u64) {
        let groups = self.groups(ops, size);
        let mut cur = src.clone();
        let mut passes = 0u64;
        for (index, group) in groups.iter().enumerate() {
            let params: Vec<Params> = group.iter().map(|op| Self::params(op, size)).collect();
            let fused = FusedParams::new(&params);
            // Only the first LUT/mask in a group is bound; the grouping above guarantees every op
            // in the group uses it.
            let lut = group
                .iter()
                .find_map(|op| match op {
                    GpuFilter::Lut { lut, .. } => Some(self.lut_view(device, queue, lut)),
                    _ => None,
                })
                .unwrap_or_else(|| self.dummy_lut.clone());
            let mask = group
                .iter()
                .find_map(|op| match op {
                    GpuFilter::Matte { mask, .. } => Some(self.mask_view(device, queue, mask)),
                    _ => None,
                })
                .unwrap_or_else(|| self.dummy_mask.clone());
            // R4: stage this group's parameters into its own slot of the shared buffer instead of
            // creating a buffer (and a bind group) per group per frame. The write happens once, in
            // `finish_frame`, and only if the bytes changed.
            let slot = self.params_slot;
            self.params_slot += 1;
            self.ensure_params(device, queue, self.params_slot);
            let at = slot as u64 * self.params_stride;
            let bytes = bytemuck::bytes_of(&fused);
            let base = at as usize;
            self.params_staged[base..base + bytes.len()].copy_from_slice(bytes);
            let bind = match self.binds.get(&BindKey {
                src: cur.clone(),
                lut: lut.clone(),
                mask: mask.clone(),
            }) {
                Some(bind) => bind.clone(),
                None => {
                    let params_buf = self.params.as_ref().expect("ensure_params made it");
                    let bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
                        label: Some("fx"),
                        layout: &self.layout,
                        entries: &[
                            wgpu::BindGroupEntry {
                                binding: 0,
                                // One slot's worth of parameters: the draw's dynamic offset picks
                                // which. Binding the whole buffer would forbid any offset (wgpu
                                // checks the offset against the binding's size).
                                resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                                    buffer: params_buf,
                                    offset: 0,
                                    size: std::num::NonZeroU64::new(
                                        std::mem::size_of::<FusedParams>() as u64,
                                    ),
                                }),
                            },
                            wgpu::BindGroupEntry {
                                binding: 1,
                                resource: wgpu::BindingResource::TextureView(&cur),
                            },
                            wgpu::BindGroupEntry {
                                binding: 2,
                                resource: wgpu::BindingResource::TextureView(&lut),
                            },
                            wgpu::BindGroupEntry {
                                binding: 3,
                                resource: wgpu::BindingResource::TextureView(&mask),
                            },
                        ],
                    });
                    self.bind_groups_created += 1;
                    self.binds.insert(
                        BindKey {
                            src: cur.clone(),
                            lut: lut.clone(),
                            mask: mask.clone(),
                        },
                        bind.clone(),
                    );
                    bind
                }
            };
            self.binds_used.push(BindKey {
                src: cur.clone(),
                lut,
                mask,
            });
            let out = match into {
                Some(view) if index + 1 == groups.len() => view.clone(),
                _ => self.target(device, size).1,
            };
            {
                let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("fx"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: &out,
                        depth_slice: None,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            // The full-screen triangle writes every pixel, so loading the recycled
                            // target (instead of clearing it) cannot show and saves the fill.
                            load: wgpu::LoadOp::Load,
                            store: wgpu::StoreOp::Store,
                        },
                    })],
                    depth_stencil_attachment: None,
                    timestamp_writes: None,
                    occlusion_query_set: None,
                    multiview_mask: None,
                });
                pass.set_pipeline(&self.pipeline);
                pass.set_bind_group(0, &bind, &[at as u32]);
                pass.draw(0..3, 0..1);
            }
            cur = out;
            passes += 1;
        }
        (cur, passes)
    }

    /// Makes the shared parameter buffer hold at least `slots` slots (growing it on demand).
    fn ensure_params(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, slots: usize) {
        if self.params.is_some() && slots <= self.params_slots {
            return;
        }
        // Growing *mid-frame*: the passes already recorded this frame bind the old buffer, so send
        // their staged parameters to it before switching (the new buffer is zeroed, and
        // `finish_frame` re-sends every slot — including those — into it, so both are right).
        let staged = self.params_slot.saturating_sub(1) * self.params_stride as usize;
        if staged > 0 {
            if let Some(old) = &self.params {
                queue.write_buffer(old, 0, &self.params_staged[..staged]);
            }
        }
        let slots = slots.next_power_of_two().max(8);
        let size = slots as u64 * self.params_stride;
        self.params = Some(device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("fx params"),
            size,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        }));
        self.params_slots = slots;
        // Keep what was staged so far; the new buffer starts zeroed, like `params_sent`.
        let mut staged_now = vec![0; size as usize];
        let kept = self.params_staged.len().min(size as usize);
        staged_now[..kept].copy_from_slice(&self.params_staged[..kept]);
        self.params_staged = staged_now;
        self.params_sent = vec![0; size as usize];
        self.binds.clear();
        self.buffers_created += 1;
    }

    /// Ends the frame's filter work: sends this frame's parameters **only if they changed**, drops
    /// bind groups for textures the frame no longer uses, and resets the slot counter.
    pub(crate) fn finish_frame(&mut self, queue: &wgpu::Queue) {
        let used = self.params_slot * self.params_stride as usize;
        if used > 0 && self.params_staged[..used] != self.params_sent[..used] {
            if let Some(buf) = &self.params {
                queue.write_buffer(buf, 0, &self.params_staged[..used]);
                self.params_sent[..used].copy_from_slice(&self.params_staged[..used]);
                self.param_writes += 1;
            }
        }
        self.binds.retain(|k, _| self.binds_used.contains(k));
        self.binds_used.clear();
        self.params_slot = 0;
    }

    /// The resource counts since the last call: (buffers created, bind groups created, param writes).
    pub(crate) fn take_counts(&mut self) -> (u64, u64, u64) {
        let counts = (
            self.buffers_created,
            self.bind_groups_created,
            self.param_writes,
        );
        self.buffers_created = 0;
        self.bind_groups_created = 0;
        self.param_writes = 0;
        counts
    }
}
