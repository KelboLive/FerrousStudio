//! Headless 3D cost of the egui shell's frame: the render pass, the geometry, the upload.
//!
//! No window, no surface, no app launch: a device is opened headless (exactly as
//! `render_bench` does), the shell's shape mix is tessellated into an offscreen target the size of
//! the window, and the egui render pass is timed with GPU timestamps. This separates what the app's
//! own `ui` probe reports as one number:
//!
//! * `clear`      — an empty pass: the `LoadOp::Clear` of the whole window
//! * `rect1/2/4`  — clear + N full-window translucent quads (the glass stack, per layer)
//! * `backdrop`   — clear + the shell's real `theme::paint_backdrop` (bg rect + 3 blob meshes)
//! * `chrome`     — the dock/status/mixer/text mix, no backdrop (the UI itself)
//! * `full_glass` — backdrop + chrome + preview quad (today's glass frame)
//! * `preview_tex`— clear + a full-window textured quad: the shape of DWM's per-present composite
//!                  of this window, measured on the same GPU (a proxy, not DWM - DWM runs in its
//!                  own process and is not measurable from inside the app)
//!
//! CPU side: the backdrop mesh build and `Context::run` + tessellate are timed and the vertex /
//! index bytes are counted, because the upload is a copy-engine cost outside the `ui` probe.
//!
//! Run: `cargo run --release` (see `docs/archive/PERF-3D-ENGINE.md` for the numbers it produced).

use std::time::Instant;

use egui::{Align2, Color32, FontId, Mesh, Painter, Pos2, Rect, Shape, Stroke, pos2, vec2};

const ITERS: usize = 300;
const CPU_ITERS: usize = 60;

/// `theme.rs` PALETTES[glass].blobs.
const BLOBS: [(f32, f32, f32, u32, u8); 3] = [
    (0.10, -0.05, 0.50, 0x8b5cf6, 77),
    (0.95, 0.05, 0.42, 0x2dd4bf, 41),
    (0.70, 1.10, 0.56, 0xec4899, 36),
];

fn rgb(v: u32) -> Color32 {
    Color32::from_rgb((v >> 16) as u8, (v >> 8) as u8, v as u8)
}

fn bg() -> Color32 {
    rgb(0x05030c)
}

/// Verbatim from `app/src/theme.rs::paint_backdrop` (n = 40, three rings, one mesh per blob).
fn blob_mesh(area: Rect, b: (f32, f32, f32, u32, u8), strength: f32) -> Mesh {
    let c = rgb(b.3);
    let centre = pos2(area.left() + b.0 * area.width(), area.top() + b.1 * area.height());
    let radius = b.2 * area.width().max(area.height());
    let mut mesh = Mesh::default();
    let a = (f32::from(b.4) * strength).min(255.0);
    let col = |alpha: f32| Color32::from_rgba_unmultiplied(c.r(), c.g(), c.b(), alpha as u8);
    mesh.colored_vertex(centre, col(a));
    const N: usize = 40;
    for (r_frac, alpha) in [(0.35, a * 0.55), (0.68, a * 0.20), (1.0, 0.0)] {
        for i in 0..N {
            let ang = i as f32 / N as f32 * std::f32::consts::TAU;
            mesh.colored_vertex(
                centre + vec2(ang.cos(), ang.sin()) * radius * r_frac,
                col(alpha),
            );
        }
    }
    let n = N as u32;
    for i in 0..n {
        mesh.add_triangle(0, 1 + i, 1 + (i + 1) % n);
    }
    for ring in 0..2u32 {
        let inner = 1 + ring * n;
        let outer = inner + n;
        for i in 0..n {
            let next = (i + 1) % n;
            let (a1, a2) = (inner + i, inner + next);
            let (b1, b2) = (outer + i, outer + next);
            mesh.add_triangle(a1, a2, b2);
            mesh.add_triangle(a1, b2, b1);
        }
    }
    mesh
}

/// `theme::paint_backdrop`: the bg rect plus the three blobs, full glass strength.
fn paint_backdrop(paint: &Painter, area: Rect) {
    paint.rect_filled(area, 0.0, bg());
    for b in BLOBS {
        paint.add(Shape::mesh(blob_mesh(area, b, 1.0)));
    }
}

fn panel(paint: &Painter, rect: Rect, radius: u8) {
    paint.rect_filled(rect, radius, Color32::from_rgba_unmultiplied(23, 17, 42, 128));
    paint.rect_stroke(
        rect,
        radius,
        Stroke::new(1.0, Color32::from_rgba_unmultiplied(139, 92, 246, 40)),
        egui::StrokeKind::Inside,
    );
}

fn label(paint: &Painter, pos: Pos2, text: &str, size: f32, color: Color32) {
    paint.text(pos, Align2::LEFT_TOP, text, FontId::proportional(size), color);
}

/// A stand-in for the shell's chrome: the vertical-layout dock set (top bar, left rail, program
/// dock with the preview, right mixer with 8 strips, status bar). It is close in *shape mix*
/// (rounded panels, borders, text runs, meter segments), not pixel-identical; the vertex and
/// triangle counts are printed so a cost can be scaled to the real UI.
fn paint_chrome(paint: &Painter, area: Rect, preview: Option<egui::TextureId>) {
    let text = Color32::from_rgb(230, 226, 240);
    let dim = Color32::from_rgb(150, 145, 170);

    let status = Rect::from_min_max(pos2(area.left(), area.bottom() - 26.0), area.max);
    paint.rect_filled(status, 0.0, Color32::from_rgba_unmultiplied(23, 17, 42, 220));
    for i in 0..12 {
        let x = status.left() + 12.0 + i as f32 * 96.0;
        label(paint, pos2(x, status.top() + 7.0), "00:00:00 live", 11.0, dim);
    }

    let rail = Rect::from_min_max(
        pos2(area.left(), area.top() + 38.0),
        pos2(area.left() + 56.0, status.top()),
    );
    panel(paint, rail, 10);
    for i in 0..7 {
        let y = rail.top() + 16.0 + i as f32 * 44.0;
        let b = Rect::from_min_size(pos2(rail.left() + 12.0, y), vec2(32.0, 32.0));
        paint.rect_filled(b, 8, Color32::from_rgba_unmultiplied(255, 255, 255, 13));
        paint.add(Shape::convex_polygon(
            vec![
                pos2(b.left() + 10.0, b.top() + 8.0),
                pos2(b.left() + 22.0, b.top() + 16.0),
                pos2(b.left() + 10.0, b.top() + 24.0),
            ],
            Color32::from_rgba_unmultiplied(255, 255, 255, 140),
            Stroke::NONE,
        ));
    }

    let top = Rect::from_min_max(area.min, pos2(area.right(), area.top() + 38.0));
    paint.rect_filled(top, 0.0, Color32::from_rgba_unmultiplied(23, 17, 42, 220));
    label(paint, pos2(top.left() + 92.0, top.top() + 11.0), "Ferrous Studio", 13.0, text);
    for i in 0..6 {
        let x = top.left() + 380.0 + i as f32 * 120.0;
        let r = Rect::from_min_size(pos2(x, top.top() + 7.0), vec2(104.0, 24.0));
        panel(paint, r, 8);
        label(paint, pos2(r.left() + 8.0, r.top() + 5.0), "Start", 11.0, text);
    }

    let mixer_w = 260.0;
    let mixer = Rect::from_min_max(
        pos2(area.right() - mixer_w, top.bottom()),
        pos2(area.right(), status.top()),
    );
    panel(paint, mixer, 10);
    let strip_w = (mixer_w - 24.0) / 8.0;
    for s in 0..8 {
        let x = mixer.left() + 6.0 + s as f32 * strip_w;
        let strip = Rect::from_min_max(
            pos2(x, mixer.top() + 34.0),
            pos2(x + strip_w - 4.0, mixer.bottom() - 8.0),
        );
        paint.rect_filled(strip, 6, Color32::from_rgba_unmultiplied(36, 29, 66, 160));
        label(paint, pos2(strip.left() + 4.0, strip.top() + 6.0), "Mic", 10.0, dim);
        for m in 0..12 {
            let y = strip.top() + 26.0 + m as f32 * 12.0;
            let seg = Rect::from_min_size(pos2(strip.left() + 6.0, y), vec2(10.0, 9.0));
            paint.rect_filled(seg, 2, Color32::from_rgba_unmultiplied(45, 212, 191, 100));
        }
        let track = Rect::from_min_size(
            pos2(strip.left() + 22.0, strip.top() + 26.0),
            vec2(6.0, 150.0),
        );
        paint.rect_filled(track, 3, Color32::from_rgba_unmultiplied(255, 255, 255, 20));
        let fill = Rect::from_min_size(
            pos2(strip.left() + 22.0, strip.top() + 96.0),
            vec2(6.0, 80.0),
        );
        paint.rect_filled(fill, 3, Color32::from_rgba_unmultiplied(139, 92, 246, 180));
        for b in 0..3 {
            let br = Rect::from_min_size(
                pos2(strip.left() + 34.0, strip.top() + 26.0 + b as f32 * 26.0),
                vec2(18.0, 20.0),
            );
            panel(paint, br, 4);
        }
    }

    let program = Rect::from_min_max(
        pos2(rail.right() + 4.0, top.bottom() + 4.0),
        pos2(mixer.left() - 4.0, status.top() - 4.0),
    );
    panel(paint, program, 10);
    label(paint, pos2(program.left() + 10.0, program.top() + 9.0), "Program", 12.0, text);
    let preview_rect = Rect::from_min_max(
        pos2(program.left() + 8.0, program.top() + 30.0),
        pos2(program.right() - 8.0, program.bottom() - 8.0),
    );
    match preview {
        Some(tex) => {
            paint.image(
                tex,
                preview_rect,
                Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
                Color32::WHITE,
            );
        }
        None => {
            paint.rect_filled(preview_rect, 4, Color32::from_rgb(20, 16, 30));
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Clear,
    Bare,
    Chrome,
    Full,
    Rects(usize),
    Textured,
}

/// One `Context::run` + tessellate of a shape mix. Returns the primitives, the texture delta (the
/// font atlas), and the CPU milliseconds.
fn run_once(
    ctx: &egui::Context,
    w: f32,
    h: f32,
    kind: Kind,
    preview: Option<egui::TextureId>,
) -> (Vec<egui::ClippedPrimitive>, egui::TexturesDelta, f64) {
    let mut input = egui::RawInput::default();
    let area = Rect::from_min_size(pos2(0.0, 0.0), vec2(w, h));
    input.screen_rect = Some(area);
    input.time = Some(1.0);
    let start = Instant::now();
    let out = ctx.run_pass(input, |ctx| {
        let paint = ctx.layer_painter(egui::LayerId::background());
        match kind {
            Kind::Clear => {}
            Kind::Bare => paint_backdrop(&paint, area),
            Kind::Chrome => paint_chrome(&paint, area, preview),
            Kind::Full => {
                paint_backdrop(&paint, area);
                paint_chrome(&paint, area, preview);
            }
            Kind::Rects(n) => {
                for i in 0..n {
                    let a = if i == 0 { 255 } else { 90 };
                    paint.rect_filled(area, 0.0, Color32::from_rgba_unmultiplied(23, 17, 42, a));
                }
            }
            Kind::Textured => match preview {
                Some(tex) => {
                    paint.rect_filled(area, 0.0, bg());
                    paint.image(
                        tex,
                        area,
                        Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
                        Color32::WHITE,
                    );
                }
                None => {}
            },
        }
    });
    let prims = ctx.tessellate(out.shapes, 1.0);
    let cpu_ms = start.elapsed().as_secs_f64() * 1e3;
    (prims, out.textures_delta, cpu_ms)
}

/// Warm, steady-state CPU cost of one frame: `Context::run` + tessellate, atlas already built.
fn run_ui(
    w: f32,
    h: f32,
    kind: Kind,
    preview: Option<egui::TextureId>,
) -> (Vec<egui::ClippedPrimitive>, egui::TexturesDelta, f64) {
    let ctx = egui::Context::default();
    let mut samples = Vec::with_capacity(CPU_ITERS);
    let mut prims = Vec::new();
    let mut delta = egui::TexturesDelta::default();
    for _ in 0..CPU_ITERS {
        let (p, d, ms) = run_once(&ctx, w, h, kind, preview);
        samples.push(ms);
        prims = p;
        delta = d;
    }
    // Drop the two warm-up frames (atlas build, first layout) and report the mean of the rest.
    samples.drain(..2);
    let ms = samples.iter().cloned().fold(f64::INFINITY, f64::min);
    (prims, delta, ms)
}

struct Gpu {
    device: wgpu::Device,
    queue: wgpu::Queue,
    qs: wgpu::QuerySet,
    resolve: wgpu::Buffer,
    read: wgpu::Buffer,
    period: f32,
    full: wgpu::Texture,
    view: wgpu::TextureView,
}

fn gpu_init(w: u32, h: u32) -> Option<Gpu> {
    let mut instance_desc = wgpu::InstanceDescriptor::new_without_display_handle();
    instance_desc.backends = wgpu::Backends::DX12;
    let instance = wgpu::Instance::new(instance_desc);
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        force_fallback_adapter: false,
        compatible_surface: None,
        ..Default::default()
    }))
    .ok()?;
    let wanted = wgpu::Features::TIMESTAMP_QUERY
        | wgpu::Features::TIMESTAMP_QUERY_INSIDE_ENCODERS
        | wgpu::Features::TIMESTAMP_QUERY_INSIDE_PASSES;
    if !adapter.features().contains(wanted) {
        eprintln!("adapter lacks timestamp queries; not measuring");
        return None;
    }
    println!("adapter: {:?}", adapter.get_info());
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        label: Some("ui3d-bench"),
        required_features: wanted,
        ..Default::default()
    }))
    .ok()?;
    let qs = device.create_query_set(&wgpu::QuerySetDescriptor {
        label: Some("ui3d"),
        ty: wgpu::QueryType::Timestamp,
        count: 2,
    });
    let resolve = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("resolve"),
        size: 16,
        usage: wgpu::BufferUsages::QUERY_RESOLVE | wgpu::BufferUsages::COPY_SRC,
        mapped_at_creation: false,
    });
    let read = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("read"),
        size: 16,
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let full = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("full"),
        size: wgpu::Extent3d {
            width: w,
            height: h,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Bgra8UnormSrgb,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    });
    let view = full.create_view(&wgpu::TextureViewDescriptor::default());
    Some(Gpu {
        period: queue.get_timestamp_period(),
        device,
        queue,
        qs,
        resolve,
        read,
        full,
        view,
    })
}

/// Milliseconds of one egui pass drawing `prims` into a `w x h` offscreen target.
///
/// One encoder-level timestamp pair brackets a batch of [`ITERS`] passes. Timestamps written
/// *inside* a render pass are not trustworthy here: on this driver/DX12 four full-window
/// translucent layers timed the same as one, because the query landed at the pass boundary. A batch
/// of passes and one pair around them measures what the queue actually spends; the batch is long
/// enough (tens of milliseconds) that the clock's granularity does not matter.
fn measure_pass(
    g: &Gpu,
    prims: &[egui::ClippedPrimitive],
    w: u32,
    h: u32,
    clear: bool,
    renderer: &mut egui_wgpu::Renderer,
) -> Option<f32> {
    let target = g.device.create_texture(&wgpu::TextureDescriptor {
        label: Some("target"),
        size: wgpu::Extent3d {
            width: w,
            height: h,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Bgra8UnormSrgb,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
        view_formats: &[],
    });
    let view = target.create_view(&wgpu::TextureViewDescriptor::default());
    let sd = egui_wgpu::ScreenDescriptor {
        size_in_pixels: [w, h],
        pixels_per_point: 1.0,
    };

    let draw = |enc: &mut wgpu::CommandEncoder| {
        let pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("egui_render"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &view,
                resolve_target: None,
                depth_slice: None,
                ops: wgpu::Operations {
                    load: if clear {
                        wgpu::LoadOp::Clear(wgpu::Color {
                            r: 0.02,
                            g: 0.01,
                            b: 0.05,
                            a: 1.0,
                        })
                    } else {
                        wgpu::LoadOp::Load
                    },
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        {
            let mut fp = pass.forget_lifetime();
            renderer.render(&mut fp, prims, &sd);
        }
    };

    // Warm-up submit: pipeline creation, buffer residency, first-use costs.
    let mut enc =
        g.device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("warm") });
    draw(&mut enc);
    g.queue.submit([enc.finish()]);
    let _ = g.device.poll(wgpu::PollType::Wait {
        submission_index: None,
        timeout: None,
    });

    let mut best = f64::INFINITY;
    for _ in 0..3 {
        let mut enc =
            g.device
                .create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("ui3d") });
        enc.write_timestamp(&g.qs, 0);
        for _ in 0..ITERS {
            draw(&mut enc);
        }
        enc.write_timestamp(&g.qs, 1);
        enc.resolve_query_set(&g.qs, 0..2, &g.resolve, 0);
        enc.copy_buffer_to_buffer(&g.resolve, 0, &g.read, 0, 16);
        g.queue.submit([enc.finish()]);
        g.read.slice(..).map_async(wgpu::MapMode::Read, |_| {});
        let _ = g.device.poll(wgpu::PollType::Wait {
            submission_index: None,
            timeout: None,
        });
        let data = g.read.slice(..).get_mapped_range().ok()?;
        let a = u64::from_le_bytes(data[0..8].try_into().ok()?);
        let b = u64::from_le_bytes(data[8..16].try_into().ok()?);
        drop(data);
        g.read.unmap();
        if b > a {
            // The fastest of three batches: the least disturbed by other GPU work.
            best = best.min((b - a) as f64 * g.period as f64 / 1e6 / ITERS as f64);
        }
    }
    best.is_finite().then(|| best as f32)
}

fn bytes(prims: &[egui::ClippedPrimitive]) -> (usize, usize) {
    let mut v = 0;
    let mut i = 0;
    for p in prims {
        if let egui::epaint::Primitive::Mesh(m) = &p.primitive {
            v += m.vertices.len();
            i += m.indices.len();
        }
    }
    (v, i)
}

fn main() {
    let area = Rect::from_min_size(pos2(0.0, 0.0), vec2(2560.0, 1369.0));
    let start = Instant::now();
    let mut verts = 0usize;
    for _ in 0..CPU_ITERS {
        let mut n = 0usize;
        for b in BLOBS {
            n += blob_mesh(area, b, 1.0).vertices.len();
        }
        verts = n;
        std::hint::black_box(n);
    }
    let build_us = start.elapsed().as_secs_f64() * 1e6 / CPU_ITERS as f64;

    let Some(g) = gpu_init(2560, 1369) else {
        println!("no headless DX12 device with timestamps");
        return;
    };
    // Fill the full-window texture so the composite proxy samples real memory.
    {
        let px = vec![0x40u8; 2560 * 4];
        for y in 0..1369 {
            g.queue.write_texture(
                wgpu::TexelCopyTextureInfo {
                    texture: &g.full,
                    mip_level: 0,
                    origin: wgpu::Origin3d { x: 0, y, z: 0 },
                    aspect: wgpu::TextureAspect::All,
                },
                &px,
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(2560 * 4),
                    rows_per_image: Some(1),
                },
                wgpu::Extent3d {
                    width: 2560,
                    height: 1,
                    depth_or_array_layers: 1,
                },
            );
        }
    }

    let mut renderer = egui_wgpu::Renderer::new(
        &g.device,
        wgpu::TextureFormat::Bgra8UnormSrgb,
        egui_wgpu::RendererOptions {
            msaa_samples: 1,
            depth_stencil_format: None,
            dithering: false,
            ..Default::default()
        },
    );
    let tex_id = renderer.register_native_texture(&g.device, &g.view, wgpu::FilterMode::Linear);

    println!("== CPU ==");
    println!(
        "backdrop mesh build (3 blobs = {verts} verts, 600 tris): {build_us:.1} us/frame"
    );

    println!();
    println!("== GPU pass, mean of {ITERS} (offscreen, no present) ==");
    println!(
        "{:>5}x{:<5} {:>11} {:>9} {:>8} {:>7} {:>8} {:>10} {:>8}",
        "w", "h", "case", "ms/pass", "p90", "verts", "indices", "upload KiB", "cpu ms"
    );
    let sizes = [(2560u32, 1369u32), (1278, 1360), (1920, 1080)];
    for (w, h) in sizes {
        for (name, kind, clear) in [
            ("empty", Kind::Clear, false),
            ("clear", Kind::Clear, true),
            ("rect1", Kind::Rects(1), true),
            ("rect2", Kind::Rects(2), true),
            ("rect4", Kind::Rects(4), true),
            ("rect20", Kind::Rects(20), true),
            ("backdrop", Kind::Bare, true),
            ("chrome", Kind::Chrome, true),
            ("full_glass", Kind::Full, true),
            ("preview_tex", Kind::Textured, true),
        ] {
            let (prims, mut delta, cpu_ms) = run_ui(w as f32, h as f32, kind, Some(tex_id));
            for (id, deltas) in delta.set.drain() {
                for d in deltas {
                    renderer.update_texture(&g.device, &g.queue, id, &d);
                }
            }
            let (v, i) = bytes(&prims);
            // The real renderer rewrites the whole vertex/index buffer every pass; this is the
            // copy-engine side of it, submitted once here.
            let mut enc = g
                .device
                .create_command_encoder(&wgpu::CommandEncoderDescriptor { label: None });
            let sd = egui_wgpu::ScreenDescriptor {
                size_in_pixels: [w, h],
                pixels_per_point: 1.0,
            };
            renderer.update_buffers(&g.device, &g.queue, &mut enc, &prims, &sd);
            g.queue.submit([enc.finish()]);
            let ms = measure_pass(&g, &prims, w, h, clear, &mut renderer).unwrap_or(f32::NAN);
            println!(
                "{w:>5}x{h:<5} {name:>11} {ms:>9.4} {v:>7} {i:>8} {:>10.1} {cpu_ms:>8.2}",
                (v as f64 * 20.0 + i as f64 * 4.0) / 1024.0
            );
        }
    }
    let _ = g.full;
}
