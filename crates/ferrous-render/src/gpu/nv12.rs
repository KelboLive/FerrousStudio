/// RGB -> NV12 (BT.709, limited range) on the GPU: a full-size luma pass
/// and a half-size chroma pass, whose bilinear sample at each 2x2 block's
/// centre averages the block. Reads back 1.5 bytes per pixel and spares the
/// CPU the conversion.
pub(super) struct Nv12Pass {
    y_tex: wgpu::Texture,
    uv_tex: wgpu::Texture,
    y_view: wgpu::TextureView,
    uv_view: wgpu::TextureView,
    y_pipe: wgpu::RenderPipeline,
    uv_pipe: wgpu::RenderPipeline,
    bind: wgpu::BindGroup,
    pub(super) y_row: u32,
    pub(super) uv_row: u32,
    /// JPEG's YCbCr instead of video's.
    pub(super) jfif: bool,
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
    let (kr, kg, kb, yoff, yscale, cscale, cbdiv, crdiv) =
        if jfif { (0.299, 0.587, 0.114, 0.0, 255.0, 255.0, 1.772, 1.402) } else { (0.2126, 0.7152, 0.0722, 16.0, 219.0, 224.0, 1.8556, 1.5748) };
    let consts = format!(
        "const KR: f32 = {kr:?};\nconst KG: f32 = {kg:?};\nconst KB: f32 = {kb:?};\nconst YOFF: f32 = {yoff:?};\nconst YSCALE: f32 = {yscale:?};\nconst CSCALE: f32 = {cscale:?};\nconst CBDIV: f32 = {cbdiv:?};\nconst CRDIV: f32 = {crdiv:?};\n"
    );
    consts + NV12_SHADER
}

impl Nv12Pass {
    pub(super) fn new(device: &wgpu::Device, target: &wgpu::Texture, w: u32, h: u32, jfif: bool) -> Self {
        let align = wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
        let tex = |label: &str, w: u32, h: u32, format| {
            device.create_texture(&wgpu::TextureDescriptor {
                label: Some(label),
                size: wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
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
        let module =
            device.create_shader_module(wgpu::ShaderModuleDescriptor { label: Some("nv12"), source: wgpu::ShaderSource::Wgsl(nv12_shader(jfif).into()) });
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
        let pl =
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor { label: Some("nv12"), bind_group_layouts: &[Some(&layout)], ..Default::default() });
        let pipe = |entry: &str, format| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("nv12"),
                layout: Some(&pl),
                vertex: wgpu::VertexState { module: &module, entry_point: Some("vs"), compilation_options: Default::default(), buffers: &[] },
                fragment: Some(wgpu::FragmentState {
                    module: &module,
                    entry_point: Some(entry),
                    compilation_options: Default::default(),
                    targets: &[Some(wgpu::ColorTargetState { format, blend: None, write_mask: wgpu::ColorWrites::ALL })],
                }),
                primitive: wgpu::PrimitiveState { topology: wgpu::PrimitiveTopology::TriangleStrip, ..Default::default() },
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
                wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(&target.create_view(&Default::default())) },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::Sampler(&sampler) },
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

    pub(super) fn encode(&self, enc: &mut wgpu::CommandEncoder, y_buf: &wgpu::Buffer, uv_buf: &wgpu::Buffer, w: u32, h: u32) {
        for (pipe, view) in [(&self.y_pipe, &self.y_view), (&self.uv_pipe, &self.uv_view)] {
            let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("nv12"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::BLACK), store: wgpu::StoreOp::Store },
                })],
                ..Default::default()
            });
            pass.set_pipeline(pipe);
            pass.set_bind_group(0, &self.bind, &[]);
            pass.draw(0..4, 0..1);
        }
        let copy = |enc: &mut wgpu::CommandEncoder, tex: &wgpu::Texture, buf: &wgpu::Buffer, row: u32, w: u32, h: u32| {
            enc.copy_texture_to_buffer(
                wgpu::TexelCopyTextureInfo { texture: tex, mip_level: 0, origin: wgpu::Origin3d::ZERO, aspect: wgpu::TextureAspect::All },
                wgpu::TexelCopyBufferInfo { buffer: buf, layout: wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(row), rows_per_image: Some(h) } },
                wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
            );
        };
        copy(enc, &self.y_tex, y_buf, self.y_row, w, h);
        copy(enc, &self.uv_tex, uv_buf, self.uv_row, w / 2, h / 2);
    }
}
