//! GPU video filters: each [`GpuFilter`] is one full-screen pass from a layer's texture into the next,
//! so a filtered source never leaves the GPU. The maths mirrors the CPU filters in `filters.rs`
//! (the CPU versions are the reference the tests compare against).

use std::collections::HashMap;
use std::sync::Arc;

use bytemuck::Zeroable;
use wgpu::util::DeviceExt;

use crate::filters::GpuFilter;
use crate::matte::Mask;

const SHADER: &str = r#"
struct P {
    ints: vec4<i32>,   // x = kind, y/z = scroll offset, w = LUT size
    f0: vec4<f32>,
    f1: vec4<f32>,
    m0: vec4<f32>,
    m1: vec4<f32>,
    m2: vec4<f32>,
    dims: vec4<i32>,   // x/y = source size, z = mask size
};
@group(0) @binding(0) var<uniform> p: P;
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

fn lut_at(r: i32, g: i32, b: i32) -> vec3<f32> { return textureLoad(lut, vec3<i32>(r, g, b), 0).rgb; }

fn lut_sample(c: vec3<f32>) -> vec3<f32> {
    let n = p.ints.w - 1;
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
    let dims = p.dims.xy;
    let kind = p.ints.x;
    var px = textureLoad(src, ip, 0);
    if (kind == 0) {
        // Chroma key (OBS's maths): distance in the Cb/Cr plane from the key colour.
        let y = luma(px.rgb);
        let cb = (px.b - y) / 1.8556;
        let cr = (px.r - y) / 1.5748;
        let base = length(vec2<f32>(cb - p.f0.x, cr - p.f0.y)) - p.f0.z;
        let alpha = pow(clamp(base / p.f0.w, 0.0, 1.0), 1.5);
        let spill = pow(clamp(base / p.f1.x, 0.0, 1.0), 1.5);
        let grey = clamp(y, 0.0, 1.0);
        return vec4<f32>(grey + (px.rgb - vec3<f32>(grey)) * spill, px.a * alpha);
    } else if (kind == 1) {
        // Colour correction: tone curve, hue rotation, saturation, opacity.
        var v = pow(px.rgb, vec3<f32>(p.f0.x));
        v = clamp((v - vec3<f32>(0.5)) * p.f0.y + vec3<f32>(0.5 + p.f0.z), vec3<f32>(0.0), vec3<f32>(1.0));
        if (p.f1.y < 0.5) {
            v = vec3<f32>(dot(p.m0.xyz, v), dot(p.m1.xyz, v), dot(p.m2.xyz, v));
        }
        let y = luma(v);
        v = clamp(vec3<f32>(y) + (v - vec3<f32>(y)) * p.f0.w, vec3<f32>(0.0), vec3<f32>(1.0));
        return vec4<f32>(v, px.a * clamp(p.f1.x, 0.0, 1.0));
    } else if (kind == 2) {
        // Scroll with wrap-around.
        let s = vec2<i32>((ip.x - p.ints.y) % dims.x + dims.x, (ip.y - p.ints.z) % dims.y + dims.y) % dims;
        return textureLoad(src, s, 0);
    } else if (kind == 3) {
        let o = lut_sample(px.rgb);
        let v = clamp(px.rgb + (o - px.rgb) * p.f0.x, vec3<f32>(0.0), vec3<f32>(1.0));
        return vec4<f32>(v, px.a);
    } else {
        // Person mask, upsampled bilinearly, sharpened around a threshold.
        let size = f32(p.dims.z);
        let hi_i = p.dims.z - 1;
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
        let t = clamp((mix(top, bot, ty) - p.f0.x) / (p.f0.y - p.f0.x), 0.0, 1.0);
        let m = t * t * (3.0 - 2.0 * t);
        return vec4<f32>(px.rgb, px.a * m);
    }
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
    dims: [i32; 4],
}

type Target = ((u32, u32), wgpu::Texture, wgpu::TextureView);

/// Filter pipeline plus the textures it needs.
pub(crate) struct Fx {
    pipeline: wgpu::RenderPipeline,
    layout: wgpu::BindGroupLayout,
    dummy_lut: wgpu::TextureView,
    dummy_mask: wgpu::TextureView,
    /// Uploaded LUTs by identity; kept while some layer still uses them.
    luts: HashMap<usize, (Arc<crate::filters::Lut3d>, wgpu::TextureView)>,
    mask: Option<(u64, wgpu::TextureView)>,
    /// Intermediate targets, free for reuse.
    free: Vec<Target>,
    /// Targets handed out for the frame being prepared; they go back to `free` on the next frame.
    used: Vec<Target>,
    /// One aligned slot per filter pass in the frame, written once per `run` and selected at draw
    /// time with a dynamic offset (as the composite pass does), so no buffer is made per pass.
    ubo: wgpu::Buffer,
    ubo_stride: u64,
    ubo_slots: usize,
    next_slot: usize,
    /// Parameters for one `run`'s passes, padded to `ubo_stride`.
    staged: Vec<u8>,
    /// Bind groups by the views they bind: parameters live at a dynamic offset, so the same views
    /// serve any op. `u64` is the frame that last used the entry.
    binds:
        HashMap<(wgpu::TextureView, wgpu::TextureView, wgpu::TextureView), (wgpu::BindGroup, u64)>,
    frame: u64,
    /// Tests only: `false` forces identity filters through a pass, to measure what skipping saves.
    #[cfg(test)]
    skip_identity: bool,
}

fn params_buffer(device: &wgpu::Device, stride: u64, slots: usize) -> wgpu::Buffer {
    device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("fx params"),
        size: stride * slots as u64,
        usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    })
}

fn target_usage() -> wgpu::TextureUsages {
    let base = wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING;
    // Tests read the final pass back to compare against the CPU/source; production never does, so
    // the extra usage (and any tiling it implies on real drivers) stays out of shipped builds.
    #[cfg(test)]
    let base = base | wgpu::TextureUsages::COPY_SRC;
    base
}

impl Fx {
    pub(crate) fn new(device: &wgpu::Device, queue: &wgpu::Queue) -> Self {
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
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: true,
                        min_binding_size: std::num::NonZeroU64::new(
                            std::mem::size_of::<Params>() as u64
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
                },
                wgpu::util::TextureDataOrder::LayerMajor,
                data,
            );
            t.create_view(&Default::default())
        };
        let align = u64::from(device.limits().min_uniform_buffer_offset_alignment).max(1);
        let ubo_stride = (std::mem::size_of::<Params>() as u64).div_ceil(align) * align;
        let ubo_slots = 8;
        let ubo = params_buffer(device, ubo_stride, ubo_slots);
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
            ubo,
            ubo_stride,
            ubo_slots,
            next_slot: 0,
            staged: Vec::new(),
            binds: HashMap::new(),
            frame: 0,
            #[cfg(test)]
            skip_identity: true,
        }
    }

    /// Call once per frame before any [`Fx::run`]: last frame's targets are free again, the pass
    /// slots restart, and LUTs and bind groups no longer in use are dropped.
    pub(crate) fn begin_frame(&mut self, live_luts: &[usize]) {
        self.frame += 1;
        self.free.append(&mut self.used);
        self.free.truncate(12);
        self.luts.retain(|k, _| live_luts.contains(k));
        let frame = self.frame;
        self.binds.retain(|_, (_, used)| frame - *used <= 1);
        self.next_slot = 0;
    }

    /// Makes room for at least `needed` parameter slots, recreating the buffer (and the bind groups
    /// that point at it) when it must grow.
    fn reserve_slots(&mut self, device: &wgpu::Device, needed: usize) {
        if needed <= self.ubo_slots {
            return;
        }
        self.ubo_slots = needed.next_power_of_two();
        self.ubo = params_buffer(device, self.ubo_stride, self.ubo_slots);
        self.binds.clear();
    }

    #[cfg(test)]
    pub(crate) fn bind_cache_len(&self) -> usize {
        self.binds.len()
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
        mask: &Mask,
    ) -> wgpu::TextureView {
        if let Some((v, view)) = &self.mask {
            if *v == mask.version {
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
            },
            wgpu::util::TextureDataOrder::LayerMajor,
            bytemuck::cast_slice(&mask.cells),
        );
        let view = t.create_view(&Default::default());
        self.mask = Some((mask.version, view.clone()));
        view
    }

    fn params(op: &GpuFilter, size: (u32, u32)) -> Params {
        let mut p = Params::zeroed();
        p.dims = [size.0 as i32, size.1 as i32, ferrous_matte::SIZE as i32, 0];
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
                p.ints[1] = (dx.round() as i64).rem_euclid(size.0 as i64) as i32;
                p.ints[2] = (dy.round() as i64).rem_euclid(size.1 as i64) as i32;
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
        }
        p
    }

    /// Whether an op needs a pass: identity filters cannot change a pixel, so they are dropped before
    /// a target, a uniform slot or a bind group is made for them. The rest keep their relative order.
    /// (Tests can pass `false` to measure the cost the skip avoids.)
    fn needs_pass(op: &GpuFilter, skip_identity: bool) -> bool {
        !(skip_identity && op.is_identity())
    }

    /// Runs `ops` over `src` (size `size`), returning the final texture view. Each step draws into a
    /// fresh or recycled target; the encoder is the caller's. A chain that (after dropping identity
    /// filters) has no passes returns `src` itself, so the layer samples its source directly.
    pub(crate) fn run(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        src: &wgpu::TextureView,
        size: (u32, u32),
        ops: &[GpuFilter],
    ) -> wgpu::TextureView {
        #[cfg(test)]
        let skip = self.skip_identity;
        #[cfg(not(test))]
        let skip = true;
        let live = ops.iter().filter(|op| Self::needs_pass(op, skip)).count();
        if live == 0 {
            return src.clone();
        }
        self.reserve_slots(device, self.next_slot + live);
        let first_slot = self.next_slot;
        let stride = self.ubo_stride as usize;
        self.staged.clear();
        self.staged.resize(live * stride, 0);
        let frame = self.frame;
        let mut cur = src.clone();
        for (i, op) in ops
            .iter()
            .filter(|op| Self::needs_pass(op, skip))
            .enumerate()
        {
            let params = Self::params(op, size);
            let at = i * stride;
            self.staged[at..at + std::mem::size_of::<Params>()]
                .copy_from_slice(bytemuck::bytes_of(&params));
            let lut = match op {
                GpuFilter::Lut { lut, .. } => self.lut_view(device, queue, lut),
                _ => self.dummy_lut.clone(),
            };
            let mask = match op {
                GpuFilter::Matte { mask, .. } => self.mask_view(device, queue, mask),
                _ => self.dummy_mask.clone(),
            };
            // The parameters sit at a dynamic offset, so this depends only on the bound views and
            // can be reused for every op (and every frame) with them.
            let key = (cur.clone(), lut, mask);
            let bind = {
                let layout = &self.layout;
                let ubo = &self.ubo;
                let entry = match self.binds.entry(key) {
                    std::collections::hash_map::Entry::Occupied(e) => e.into_mut(),
                    std::collections::hash_map::Entry::Vacant(e) => {
                        let (cur, lut, mask) = e.key();
                        let bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
                            label: Some("fx"),
                            layout,
                            entries: &[
                                wgpu::BindGroupEntry {
                                    binding: 0,
                                    resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                                        buffer: ubo,
                                        offset: 0,
                                        size: std::num::NonZeroU64::new(
                                            std::mem::size_of::<Params>() as u64,
                                        ),
                                    }),
                                },
                                wgpu::BindGroupEntry {
                                    binding: 1,
                                    resource: wgpu::BindingResource::TextureView(cur),
                                },
                                wgpu::BindGroupEntry {
                                    binding: 2,
                                    resource: wgpu::BindingResource::TextureView(lut),
                                },
                                wgpu::BindGroupEntry {
                                    binding: 3,
                                    resource: wgpu::BindingResource::TextureView(mask),
                                },
                            ],
                        });
                        e.insert((bg, 0))
                    }
                };
                entry.1 = frame;
                entry.0.clone()
            };
            let (_tex, out) = self.target(device, size);
            let offset = ((first_slot + i) as u64 * self.ubo_stride) as u32;
            {
                let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("fx"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: &out,
                        depth_slice: None,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            // The full-screen triangle covers the whole target.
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
                pass.set_bind_group(0, &bind, &[offset]);
                pass.draw(0..3, 0..1);
            }
            cur = out;
        }
        queue.write_buffer(&self.ubo, first_slot as u64 * self.ubo_stride, &self.staged);
        self.next_slot += live;
        cur
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ferrous_core::VideoFrame;
    use std::time::{Duration, Instant};

    /// The shader reads its source and mask sizes from the uniform instead of `textureDimensions`,
    /// so the Rust side must fill them in for every op.
    #[test]
    fn params_carry_source_and_mask_sizes() {
        let p = Fx::params(&GpuFilter::Scroll { dx: 7.0, dy: -5.0 }, (1920, 1080));
        assert_eq!(p.dims, [1920, 1080, ferrous_matte::SIZE as i32, 0]);
        // Scroll still wraps within that size.
        assert_eq!(p.ints[1], 7);
        assert_eq!(p.ints[2], 1080 - 5);
    }

    fn neutral_color() -> GpuFilter {
        GpuFilter::ColorCorrection {
            gamma: 0.0,
            contrast: 0.0,
            brightness: 0.0,
            saturation: 0.0,
            hue_shift: 0.0,
            opacity: 1.0,
        }
    }

    /// A valid 2×2×2 LUT (identity, though at amount 0 the entries do not matter).
    fn zero_amount_lut() -> GpuFilter {
        let mut text = String::from("LUT_3D_SIZE 2\n");
        for b in 0..2 {
            for g in 0..2 {
                for r in 0..2 {
                    text.push_str(&format!("{r} {g} {b}\n"));
                }
            }
        }
        GpuFilter::Lut {
            lut: Arc::new(crate::filters::Lut3d::parse(&text).unwrap()),
            amount: 0.0,
        }
    }

    fn identity_chain() -> Vec<GpuFilter> {
        vec![
            neutral_color(),
            GpuFilter::Scroll { dx: 0.0, dy: 0.0 },
            zero_amount_lut(),
            neutral_color(),
        ]
    }

    #[test]
    fn only_identity_ops_are_dropped() {
        let chain = identity_chain();
        assert_eq!(
            chain.iter().filter(|op| Fx::needs_pass(op, true)).count(),
            0,
            "an all-identity chain must cost no passes"
        );
        assert_eq!(
            chain.iter().filter(|op| Fx::needs_pass(op, false)).count(),
            4,
            "the test knob restores the pre-change pass count"
        );

        // One real filter in the middle keeps its place and is the only pass.
        let real = GpuFilter::Scroll { dx: 3.0, dy: 0.0 };
        let chain = [neutral_color(), real.clone(), zero_amount_lut()];
        let live: Vec<&GpuFilter> = chain.iter().filter(|op| Fx::needs_pass(op, true)).collect();
        assert_eq!(live.len(), 1);
        assert!(*live[0] == real);
    }

    fn gpu() -> Option<(wgpu::Device, wgpu::Queue)> {
        let mut desc = wgpu::InstanceDescriptor::new_without_display_handle_from_env();
        if cfg!(windows) && std::env::var_os("WGPU_BACKEND").is_none() {
            // As in `gpu.rs`: never OpenGL, whose adapter probe opens a hidden window.
            desc.backends = wgpu::Backends::VULKAN | wgpu::Backends::DX12;
        }
        let instance = wgpu::Instance::new(desc);
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            force_fallback_adapter: false,
            compatible_surface: None,
            ..Default::default()
        }))
        .map_err(|e| {
            eprintln!("no GPU adapter ({e}); skipping");
            e
        })
        .ok()?;
        pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default())).ok()
    }

    fn pattern(w: u32, h: u32) -> Vec<u8> {
        let mut d = Vec::with_capacity((w * h * 4) as usize);
        for y in 0..h {
            for x in 0..w {
                d.extend_from_slice(&[
                    (x * 7 % 256) as u8,
                    (y * 5 % 256) as u8,
                    ((x * 13 + y * 3) % 256) as u8,
                    255 - (x % 4) as u8,
                ]);
            }
        }
        d
    }

    fn upload(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        size: (u32, u32),
        data: &[u8],
    ) -> (wgpu::Texture, wgpu::TextureView) {
        let tex = device.create_texture_with_data(
            queue,
            &wgpu::TextureDescriptor {
                label: Some("fx test source"),
                size: wgpu::Extent3d {
                    width: size.0,
                    height: size.1,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Bgra8Unorm,
                usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_SRC,
                view_formats: &[],
            },
            wgpu::util::TextureDataOrder::LayerMajor,
            data,
        );
        let view = tex.create_view(&Default::default());
        (tex, view)
    }

    /// The BGRA bytes of a texture view (row padding removed).
    fn read_back(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        view: &wgpu::TextureView,
        size: (u32, u32),
    ) -> Vec<u8> {
        let unpadded = size.0 * 4;
        let padded = unpadded.div_ceil(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT)
            * wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
        let buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("fx test readback"),
            size: u64::from(padded) * u64::from(size.1),
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut enc = device.create_command_encoder(&Default::default());
        enc.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo {
                texture: view.texture(),
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyBufferInfo {
                buffer: &buf,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(padded),
                    rows_per_image: Some(size.1),
                },
            },
            wgpu::Extent3d {
                width: size.0,
                height: size.1,
                depth_or_array_layers: 1,
            },
        );
        queue.submit([enc.finish()]);
        let slice = buf.slice(..);
        slice.map_async(wgpu::MapMode::Read, |_| {});
        let _ = device.poll(wgpu::PollType::Wait {
            submission_index: None,
            timeout: Some(Duration::from_secs(10)),
        });
        let data = slice.get_mapped_range().expect("map fx readback");
        let mut out = Vec::with_capacity((unpadded * size.1) as usize);
        for row in data.chunks(padded as usize) {
            out.extend_from_slice(&row[..unpadded as usize]);
        }
        out
    }

    /// Runs `ops` once through a fresh frame and returns the picture that reached the composite.
    fn run_once(
        fx: &mut Fx,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        src: &wgpu::TextureView,
        size: (u32, u32),
        ops: &[GpuFilter],
    ) -> Vec<u8> {
        let live: Vec<usize> = ops
            .iter()
            .filter_map(|f| match f {
                GpuFilter::Lut { lut, .. } => Some(Arc::as_ptr(lut) as usize),
                _ => None,
            })
            .collect();
        fx.begin_frame(&live);
        let mut enc = device.create_command_encoder(&Default::default());
        let out = fx.run(device, queue, &mut enc, src, size, ops);
        queue.submit([enc.finish()]);
        read_back(device, queue, &out, size)
    }

    /// A chain of identity filters is the unfiltered source, bit for bit: skipping their passes
    /// must not introduce a copy, a clear or an 8-bit round trip. The CPU reference agrees within
    /// its usual rounding (the CPU curve is `pow`-based, so a neutral value can land 1 level off).
    #[test]
    fn gpu_identity_filter_chain_matches_the_source_exactly() {
        let Some((device, queue)) = gpu() else { return };
        let size = (96, 64);
        let source = pattern(size.0, size.1);
        let (_tex, src) = upload(&device, &queue, size, &source);
        let mut fx = Fx::new(&device, &queue);

        let chain = identity_chain();
        let out = run_once(&mut fx, &device, &queue, &src, size, &chain);
        assert_eq!(out, source, "an identity filter chain changed a pixel");

        let frame = VideoFrame::new(size.0, size.1, source.clone());
        let cpu = crate::filters::apply_plan_cpu(&frame, &chain);
        let worst = out
            .iter()
            .zip(cpu.data.iter())
            .map(|(a, b)| (*a as i32 - *b as i32).abs())
            .max()
            .unwrap();
        assert!(worst <= 1, "GPU and CPU identity chains differ by {worst}");
    }

    /// Dropping identity filters must leave the real ones running: the same chain with one real
    /// colour filter is bit-identical to that filter on its own, and differs from the source.
    #[test]
    fn gpu_chain_with_one_real_filter_still_runs_it() {
        let Some((device, queue)) = gpu() else { return };
        let size = (96, 64);
        let source = pattern(size.0, size.1);
        let (_tex, src) = upload(&device, &queue, size, &source);
        let mut fx = Fx::new(&device, &queue);

        let real = GpuFilter::ColorCorrection {
            gamma: 0.3,
            contrast: 0.2,
            brightness: 0.1,
            saturation: 0.4,
            hue_shift: 40.0,
            opacity: 0.8,
        };
        let chain = vec![
            neutral_color(),
            GpuFilter::Scroll { dx: 0.0, dy: 0.0 },
            real.clone(),
            zero_amount_lut(),
        ];
        let alone = vec![real];
        let with_identities = run_once(&mut fx, &device, &queue, &src, size, &chain);
        let real_only = run_once(&mut fx, &device, &queue, &src, size, &alone);
        assert_eq!(
            with_identities, real_only,
            "identity filters around a real one changed its output"
        );
        assert_ne!(with_identities, source, "the real filter did not run");
    }

    fn median(mut times: Vec<f64>) -> f64 {
        times.sort_by(f64::total_cmp);
        times[times.len() / 2]
    }

    /// Timing report (ignored by default). Run with:
    /// `cargo test -p ferrous-render --lib -- --ignored --nocapture bench_identity_filters_1440p`
    ///
    /// A 1440p layer with four identity filters: 50 timed runs after 10 warm-up runs, median wall
    /// time from `run` through submission and GPU completion. "before" forces the old behaviour (all
    /// four passes) with the test knob; "after" is this change. The real-filter case shows a pass
    /// still costs what it did.
    #[test]
    #[ignore = "timing report; run with --ignored --nocapture"]
    fn bench_identity_filters_1440p() {
        let Some((device, queue)) = gpu() else { return };
        let size = (2560u32, 1440u32);
        let source = pattern(size.0, size.1);
        let (_tex, src) = upload(&device, &queue, size, &source);
        let mut fx = Fx::new(&device, &queue);

        let identities = identity_chain();
        let real = vec![
            neutral_color(),
            GpuFilter::ColorCorrection {
                gamma: 0.2,
                contrast: 0.1,
                brightness: 0.05,
                saturation: 0.3,
                hue_shift: 25.0,
                opacity: 0.9,
            },
            GpuFilter::Scroll { dx: 0.0, dy: 0.0 },
            zero_amount_lut(),
        ];

        let measure = |fx: &mut Fx, ops: &[GpuFilter], skip: bool| -> f64 {
            fx.skip_identity = skip;
            let live: Vec<usize> = ops
                .iter()
                .filter_map(|f| match f {
                    GpuFilter::Lut { lut, .. } => Some(Arc::as_ptr(lut) as usize),
                    _ => None,
                })
                .collect();
            for _ in 0..10 {
                fx.begin_frame(&live);
                let mut enc = device.create_command_encoder(&Default::default());
                let _ = fx.run(&device, &queue, &mut enc, &src, size, ops);
                queue.submit([enc.finish()]);
                let _ = device.poll(wgpu::PollType::Wait {
                    submission_index: None,
                    timeout: Some(Duration::from_secs(10)),
                });
            }
            let mut times = Vec::with_capacity(50);
            for _ in 0..50 {
                fx.begin_frame(&live);
                let start = Instant::now();
                let mut enc = device.create_command_encoder(&Default::default());
                let _ = fx.run(&device, &queue, &mut enc, &src, size, ops);
                queue.submit([enc.finish()]);
                let _ = device.poll(wgpu::PollType::Wait {
                    submission_index: None,
                    timeout: Some(Duration::from_secs(10)),
                });
                times.push(start.elapsed().as_secs_f64() * 1e3);
            }
            median(times)
        };

        let before = measure(&mut fx, &identities, false);
        let after = measure(&mut fx, &identities, true);
        let real = measure(&mut fx, &real, true);
        println!(
            "1440p, 4 identity filters: before {before:.3} ms (4 passes), after {after:.3} ms (0 \
             passes); with 1 real colour filter {real:.3} ms"
        );
        assert!(
            after < before,
            "skipping identity passes saved nothing ({after:.3} vs {before:.3} ms)"
        );
    }
}
