//! Prove the production link for the Qt preview:
//!
//! wgpu renders into an **app-allocated** D3D12 texture with an NT shared
//! handle; a second D3D11 device opens that handle, copies to a staging
//! texture, maps it, and verifies a known pattern pixel by pixel.
//!
//! Run `cargo run --release` in this directory. See README.md for the full
//! findings and the API `ferrous-render` should adopt.

#![cfg(windows)]

mod debug;
mod readback;
mod shared;

use std::io::Write as IoWrite;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

use anyhow::{bail, Context, Result};
use shared::{Format, InitialState, SharedCanvas};
use windows::Win32::Graphics::Direct3D12::ID3D12Device;

const DEFAULT_WIDTH: u32 = 640;
const DEFAULT_HEIGHT: u32 = 360;
const BAR_WIDTH: u32 = 8;
const BAR_STEP: u32 = 4;

struct Args {
    format: Format,
    width: u32,
    height: u32,
    frames: u32,
    simultaneous: bool,
    initial: InitialState,
    readback: bool,
    validation: bool,
    gpu_copy: bool,
    out_dir: PathBuf,
}

impl Default for Args {
    fn default() -> Self {
        Self {
            format: Format::Bgra8,
            width: DEFAULT_WIDTH,
            height: DEFAULT_HEIGHT,
            frames: 90,
            simultaneous: true,
            initial: InitialState::Uninitialized,
            readback: true,
            validation: true,
            gpu_copy: false,
            out_dir: PathBuf::from("."),
        }
    }
}

fn usage() {
    println!(
        "\
qt-wgpu-share-spike - render with wgpu into a D3D12 shared texture, read it from D3D11

USAGE:
    cargo run --release [OPTIONS]

OPTIONS:
    --format bgra8|rgba8|rgba16f   Texture format (default bgra8)
    --size WxH                     Texture size (default 640x360)
    --frames N                     Frames to render (default 90)
    --no-readback                  Do not create the D3D11 device; measure submit only
    --no-simultaneous              Omit D3D12_HEAP_FLAG_ALLOW_SIMULTANEOUS_ACCESS
    --initial uninitialized|color-target
                                   What wgpu assumes about the initial resource state
    --no-validation                Disable wgpu/D3D12 validation (for timing runs)
    --gpu-copy                     After rendering, copy the shared texture with wgpu
                                   (tests the compositor's readback path/barriers)
    --out DIR                      Where to write readback PPM evidence (default .)
    -h, --help                     Show this help"
    );
}

fn parse_args() -> Result<Option<Args>> {
    let mut args = Args::default();
    let mut it = std::env::args().skip(1);
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "-h" | "--help" => {
                usage();
                return Ok(None);
            }
            "--format" => {
                let v = it.next().context("--format needs a value")?;
                args.format = match v.as_str() {
                    "bgra8" | "bgra" => Format::Bgra8,
                    "rgba8" | "rgba" => Format::Rgba8,
                    "rgba16f" | "rgba16" => Format::Rgba16F,
                    other => bail!("unknown format {other:?} (bgra8, rgba8, rgba16f)"),
                };
            }
            "--size" => {
                let v = it.next().context("--size needs WxH")?;
                let (w, h) = v
                    .split_once('x')
                    .or_else(|| v.split_once('X'))
                    .context("--size must look like 640x360")?;
                args.width = w.parse().context("--size width")?;
                args.height = h.parse().context("--size height")?;
            }
            "--frames" => {
                args.frames = it
                    .next()
                    .context("--frames needs a number")?
                    .parse()
                    .context("--frames")?;
            }
            "--no-readback" => args.readback = false,
            "--no-simultaneous" => args.simultaneous = false,
            "--initial" => {
                let v = it.next().context("--initial needs a value")?;
                args.initial = match v.as_str() {
                    "uninitialized" | "uninit" => InitialState::Uninitialized,
                    "color-target" | "render-target" => InitialState::ColorTarget,
                    other => bail!("unknown initial state {other:?} (uninitialized, color-target)"),
                };
            }
            "--no-validation" => args.validation = false,
            "--gpu-copy" => args.gpu_copy = true,
            "--out" => args.out_dir = PathBuf::from(it.next().context("--out needs a path")?),
            other => bail!("unknown argument {other:?} (try --help)"),
        }
    }
    anyhow::ensure!(args.frames > 0, "--frames must be at least 1");
    Ok(Some(args))
}

fn main() -> Result<()> {
    let Some(args) = parse_args()? else {
        return Ok(());
    };
    println!("qt-wgpu-share-spike");
    println!(
        "  format={} size={}x{} frames={} readback={} simultaneous={} initial={:?} validation={}",
        args.format.label(),
        args.width,
        args.height,
        args.frames,
        args.readback,
        args.simultaneous,
        args.initial,
        args.validation
    );

    let mut instance_desc = wgpu::InstanceDescriptor::new_without_display_handle();
    instance_desc.backends = wgpu::Backends::DX12;
    if args.validation {
        instance_desc.flags = wgpu::InstanceFlags::debugging();
    }
    let instance = wgpu::Instance::new(instance_desc);

    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        force_fallback_adapter: false,
        compatible_surface: None,
        ..Default::default()
    }))
    .context("no wgpu adapter")?;
    let info = adapter.get_info();
    println!(
        "  adapter: {} ({:?}, {:?})",
        info.name, info.backend, info.device_type
    );
    anyhow::ensure!(
        info.backend == wgpu::Backend::Dx12,
        "this spike needs the wgpu DX12 backend, got {:?}",
        info.backend
    );

    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        label: Some("qt-wgpu-share-spike"),
        required_features: wgpu::Features::empty(),
        ..Default::default()
    }))
    .context("request_device")?;

    // Surface wgpu validation errors on stderr instead of panicking in a worker.
    device.on_uncaptured_error(Arc::new(|err| {
        eprintln!("[wgpu uncaptured error] {err}");
    }));

    let raw_device: ID3D12Device = unsafe {
        device
            .as_hal::<wgpu::hal::api::Dx12>()
            .context("not a D3D12 device")?
            .raw_device()
            .clone()
    };

    // Clear messages from device/pipeline setup so the final report only covers
    // the shared-resource operations.
    let before = debug::drain(&raw_device);
    println!(
        "  D3D12 debug layer: {} ({} stale messages dropped)",
        if before.available {
            "available"
        } else {
            "unavailable"
        },
        before.lines.len()
    );
    if args.validation && !before.available {
        println!("  note: validation was requested but no D3D12 debug layer is installed");
    }

    let canvas = SharedCanvas::new(
        &device,
        (args.width, args.height),
        args.format,
        args.simultaneous,
        args.initial,
    )
    .context("create shared D3D12 texture")?;
    let luid = canvas.luid;
    println!(
        "  shared texture created: {}x{} {} handle=0x{:X} fence_handle=0x{:X} luid={:08X}:{:08X}",
        canvas.size.0,
        canvas.size.1,
        canvas.format.label(),
        canvas.handle.0 as usize,
        canvas.fence_handle.0 as usize,
        luid.HighPart as u32,
        luid.LowPart
    );
    println!(
        "  heap_flags = SHARED | resource_flags = ALLOW_RENDER_TARGET{}",
        if args.simultaneous {
            " | ALLOW_SIMULTANEOUS_ACCESS"
        } else {
            ""
        }
    );

    let readback = if args.readback {
        Some(
            readback::Readback::new(luid, canvas.handle, canvas.fence_handle, args.format)
                .context("open the shared texture from D3D11")?,
        )
    } else {
        None
    };
    if let Some(rb) = &readback {
        anyhow::ensure!(
            rb.size() == (args.width, args.height),
            "D3D11 opened {}x{}, expected {}x{}",
            rb.size().0,
            rb.size().1,
            args.width,
            args.height
        );
        println!("  D3D11 device opened the shared texture (OpenSharedResource1)");
    }

    let renderer = Renderer::new(&device, args.format, (args.width, args.height));
    let mut encode_us = Vec::with_capacity(args.frames as usize);
    let mut submit_us = Vec::with_capacity(args.frames as usize);
    let mut readback_us = Vec::with_capacity(args.frames as usize);
    let mut frame_us = Vec::with_capacity(args.frames as usize);
    let mut verify_us = Vec::with_capacity(args.frames as usize);

    let mut next_signal = 1u64;
    let mut last_free: Option<u64> = None;
    let mut total_mismatches = 0usize;
    let mut bad_frames = 0usize;
    let mut saved = Vec::new();
    let last_frame = args.frames - 1;

    for frame_index in 0..args.frames {
        let frame_start = Instant::now();
        // Do not overwrite a buffer the D3D11 consumer is still sampling.
        if let Some(free) = last_free.take() {
            canvas.stage_wait(&queue, free)?;
        }
        // wgpu-hal enqueues this after the render command list of the submit
        // below, so D3D11 observes finished pixels.
        canvas.stage_signal(&queue, next_signal)?;

        let timing = renderer.render(&device, &queue, &canvas, frame_index);
        encode_us.push(timing.encode_us);
        submit_us.push(timing.submit_us);

        if let Some(rb) = &readback {
            let t = Instant::now();
            let read = rb.wait_and_read(next_signal)?;
            readback_us.push(t.elapsed().as_secs_f64() * 1e6);
            // Stop the production-path timer before the CPU-side pixel check.
            frame_us.push(frame_start.elapsed().as_secs_f64() * 1e6);

            let verify_start = Instant::now();
            let verify = verify_frame(&read, frame_index, args.width, args.height);
            verify_us.push(verify_start.elapsed().as_secs_f64() * 1e6);
            if !verify.clean() {
                total_mismatches += verify.mismatches;
                bad_frames += 1;
                eprintln!(
                    "  frame {frame_index}: {} mismatched bytes; first at {:?}",
                    verify.mismatches, verify.first
                );
            }

            if frame_index == 0 || frame_index == 5 || frame_index == last_frame {
                print_evidence(&read, frame_index, args.width, args.height);
                if args.out_dir != Path::new("") {
                    let path = args.out_dir.join(format!(
                        "readback_{}_frame{:03}.ppm",
                        args.format.label().to_lowercase(),
                        frame_index
                    ));
                    if let Err(e) = write_ppm(&path, &read) {
                        eprintln!("  could not write {}: {e}", path.display());
                    } else {
                        saved.push(path);
                    }
                }
            }

            // Free the buffer again, after the copy that read it.
            let free = next_signal + 1;
            rb.release(free)?;
            last_free = Some(free);
            next_signal = free + 1;
        } else {
            next_signal += 1;
            frame_us.push(frame_start.elapsed().as_secs_f64() * 1e6);
        }
    }

    // Make sure wgpu has finished everything before dropping the canvas.
    let _ = device.poll(wgpu::PollType::wait_indefinitely());

    // ferrous-render reads the canvas back with wgpu (copy_texture_to_buffer)
    // for its encoder. Exercise that transition after the GPU is idle, when the
    // simultaneous-access texture has decayed to COMMON while wgpu's tracker
    // still believes it is COLOR_TARGET.
    if args.gpu_copy {
        let padded_row = (args.width * 4).div_ceil(256) * 256;
        let buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("gpu copy"),
            size: u64::from(padded_row) * u64::from(args.height),
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("gpu copy"),
        });
        encoder.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo {
                texture: &canvas.texture,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyBufferInfo {
                buffer: &buffer,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(padded_row),
                    rows_per_image: Some(args.height),
                },
            },
            wgpu::Extent3d {
                width: args.width,
                height: args.height,
                depth_or_array_layers: 1,
            },
        );
        queue.submit([encoder.finish()]);
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
        println!("  wgpu copy_texture_to_buffer after GPU idle: submitted");
    }

    println!();
    if readback.is_some() {
        println!(
            "  pixel verification: {} / {} frames clean ({} mismatched bytes total)",
            args.frames as usize - bad_frames,
            args.frames,
            total_mismatches
        );
    }

    let after = debug::drain(&raw_device);
    if after.available {
        println!(
            "  D3D12 validation: {} errors, {} warnings ({} messages during the run)",
            after.errors,
            after.warnings,
            after.lines.len()
        );
        for line in after.lines.iter().take(20) {
            println!("    {line}");
        }
    } else {
        println!("  D3D12 validation: debug layer unavailable");
    }

    println!();
    println!("  per-frame CPU cost (microseconds):");
    println!("    record+encode: {}", stats(&encode_us));
    println!("    queue.submit:  {}", stats(&submit_us));
    if !readback_us.is_empty() {
        println!(
            "    D3D11 readback (wait+copy+map): {}",
            stats(&readback_us)
        );
    }
    println!(
        "    production path (encode+submit+readback if enabled): {}",
        stats(&frame_us)
    );
    if !verify_us.is_empty() {
        println!(
            "    CPU pixel verification (test only): {}",
            stats(&verify_us)
        );
    }

    println!();
    if saved.is_empty() {
        println!("  evidence images: none (readback disabled)");
    } else {
        for p in &saved {
            println!("  evidence image: {}", p.display());
        }
    }

    if total_mismatches > 0 {
        bail!("pixel verification failed: {total_mismatches} mismatched bytes");
    }
    if after.errors > 0 {
        bail!("D3D12 validation reported {} errors", after.errors);
    }
    println!("  result: PASS");
    Ok(())
}

struct Timing {
    encode_us: f64,
    submit_us: f64,
}

struct Renderer {
    pipeline: wgpu::RenderPipeline,
    bind_group: wgpu::BindGroup,
    uniform: wgpu::Buffer,
    size: (u32, u32),
}

impl Renderer {
    fn new(device: &wgpu::Device, format: Format, size: (u32, u32)) -> Self {
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("pattern"),
            source: wgpu::ShaderSource::Wgsl(SHADER.into()),
        });
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("pattern"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            }],
        });
        let uniform = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("pattern params"),
            size: 16,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("pattern"),
            layout: &layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: uniform.as_entire_binding(),
            }],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("pattern"),
            bind_group_layouts: &[Some(&layout)],
            ..Default::default()
        });
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("pattern"),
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
                    format: format.wgpu(),
                    blend: None,
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: Default::default(),
            multiview_mask: None,
            cache: None,
        });
        Self {
            pipeline,
            bind_group,
            uniform,
            size,
        }
    }

    fn render(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        canvas: &SharedCanvas,
        frame: u32,
    ) -> Timing {
        let mut params = [0u8; 16];
        params[0..4].copy_from_slice(&self.size.0.to_le_bytes());
        params[4..8].copy_from_slice(&self.size.1.to_le_bytes());
        params[8..12].copy_from_slice(&frame.to_le_bytes());

        let encode_start = Instant::now();
        queue.write_buffer(&self.uniform, 0, &params);
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("pattern"),
        });
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("pattern"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &canvas.view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_pipeline(&self.pipeline);
            pass.set_bind_group(0, &self.bind_group, &[]);
            pass.draw(0..3, 0..1);
        }
        let command = encoder.finish();
        let encode_us = encode_start.elapsed().as_secs_f64() * 1e6;

        let submit_start = Instant::now();
        queue.submit([command]);
        let submit_us = submit_start.elapsed().as_secs_f64() * 1e6;
        Timing {
            encode_us,
            submit_us,
        }
    }
}

const SHADER: &str = r#"
struct Params {
    size: vec2<u32>,
    frame: u32,
    pad: u32,
};
@group(0) @binding(0) var<uniform> p: Params;

@vertex
fn vs(@builtin(vertex_index) i: u32) -> @builtin(position) vec4<f32> {
    var pos = array<vec2<f32>, 3>(
        vec2<f32>(-1.0, -1.0),
        vec2<f32>( 3.0, -1.0),
        vec2<f32>(-1.0,  3.0),
    );
    return vec4<f32>(pos[i], 0.0, 1.0);
}

@fragment
fn fs(@builtin(position) frag: vec4<f32>) -> @location(0) vec4<f32> {
    let x = u32(frag.x);
    let y = u32(frag.y);
    // A yellow bar that moves 4 px per frame proves the texture is rewritten.
    let bar = (p.frame * 4u) % p.size.x;
    if (x >= bar && x < bar + 8u) {
        return vec4<f32>(1.0, 1.0, 0.0, 1.0);
    }
    let right = x >= p.size.x / 2u;
    let bottom = y >= p.size.y / 2u;
    if (bottom) {
        return select(vec4<f32>(0.0, 0.0, 1.0, 1.0), vec4<f32>(1.0, 1.0, 1.0, 1.0), right);
    }
    return select(vec4<f32>(1.0, 0.0, 0.0, 1.0), vec4<f32>(0.0, 1.0, 0.0, 1.0), right);
}
"#;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Color {
    Red,
    Green,
    Blue,
    White,
    Yellow,
}

fn color_at(x: u32, y: u32, w: u32, h: u32, frame: u32) -> Color {
    let bar = (frame.wrapping_mul(BAR_STEP)) % w;
    if x >= bar && x < bar.wrapping_add(BAR_WIDTH) {
        return Color::Yellow;
    }
    let right = x >= w / 2;
    let bottom = y >= h / 2;
    match (bottom, right) {
        (false, false) => Color::Red,
        (false, true) => Color::Green,
        (true, false) => Color::Blue,
        (true, true) => Color::White,
    }
}

fn expected_rgba8(color: Color) -> [u8; 4] {
    match color {
        Color::Red => [255, 0, 0, 255],
        Color::Green => [0, 255, 0, 255],
        Color::Blue => [0, 0, 255, 255],
        Color::White => [255, 255, 255, 255],
        Color::Yellow => [255, 255, 0, 255],
    }
}

fn expected_rgba16f(color: Color) -> [u16; 4] {
    let one = 0x3C00u16;
    match color {
        Color::Red => [one, 0, 0, one],
        Color::Green => [0, one, 0, one],
        Color::Blue => [0, 0, one, one],
        Color::White => [one, one, one, one],
        Color::Yellow => [one, one, 0, one],
    }
}

struct Verify {
    mismatches: usize,
    first: Option<(u32, u32, Vec<u8>, Vec<u8>)>,
}

impl Verify {
    fn clean(&self) -> bool {
        self.mismatches == 0
    }
}

fn verify_frame(frame: &readback::Frame, frame_index: u32, w: u32, h: u32) -> Verify {
    let mut mismatches = 0;
    let mut first = None;
    let bpp = frame.format.bytes_per_pixel() as usize;
    for y in 0..h {
        let row = &frame.data[y as usize * frame.row_pitch as usize..];
        for x in 0..w {
            let actual = &row[x as usize * bpp..x as usize * bpp + bpp];
            let expected: Vec<u8> = match frame.format {
                Format::Bgra8 => {
                    let c = expected_rgba8(color_at(x, y, w, h, frame_index));
                    vec![c[2], c[1], c[0], c[3]]
                }
                Format::Rgba8 => expected_rgba8(color_at(x, y, w, h, frame_index)).to_vec(),
                Format::Rgba16F => {
                    let c = expected_rgba16f(color_at(x, y, w, h, frame_index));
                    c.iter().flat_map(|v| v.to_le_bytes()).collect()
                }
            };
            if actual != expected.as_slice() {
                mismatches += 1;
                if first.is_none() {
                    first = Some((x, y, actual.to_vec(), expected));
                }
            }
        }
    }
    Verify { mismatches, first }
}

fn sample(frame: &readback::Frame, x: u32, y: u32) -> String {
    let px = frame.pixel(x, y);
    match frame.format {
        Format::Bgra8 => format!(
            "BGRA {:02X} {:02X} {:02X} {:02X}",
            px[0], px[1], px[2], px[3]
        ),
        Format::Rgba8 => format!(
            "RGBA {:02X} {:02X} {:02X} {:02X}",
            px[0], px[1], px[2], px[3]
        ),
        Format::Rgba16F => {
            let v: Vec<u16> = px
                .chunks_exact(2)
                .map(|b| u16::from_le_bytes([b[0], b[1]]))
                .collect();
            format!(
                "F16 bits {:04X} {:04X} {:04X} {:04X}",
                v[0], v[1], v[2], v[3]
            )
        }
    }
}

fn print_evidence(frame: &readback::Frame, frame_index: u32, w: u32, h: u32) {
    let bar = (frame_index.wrapping_mul(BAR_STEP)) % w;
    let (qx, qy) = (w / 4, h / 4);
    let (tx, ty) = (3 * w / 4, 3 * h / 4);
    println!(
        "  frame {frame_index} readback {}x{} {}:",
        frame.width,
        frame.height,
        frame.format.label()
    );
    println!(
        "    TL({qx},{qy})={}  TR({tx},{qy})={}  BL({qx},{ty})={}  BR({tx},{ty})={}",
        sample(frame, qx, qy),
        sample(frame, tx, qy),
        sample(frame, qx, ty),
        sample(frame, tx, ty),
    );
    let bx = (bar + BAR_WIDTH / 2).min(w - 1);
    println!(
        "    moving bar x={bar}..{} at ({bx},{qy})={}",
        (bar + BAR_WIDTH).min(w),
        sample(frame, bx, qy)
    );
}

fn stats(values: &[f64]) -> String {
    if values.is_empty() {
        return "no samples".into();
    }
    let mut v = values.to_vec();
    v.sort_by(|a, b| a.total_cmp(b));
    let sum: f64 = v.iter().sum();
    let avg = sum / v.len() as f64;
    let p50 = v[v.len() * 50 / 100];
    let p95 = v[(v.len() * 95 / 100).min(v.len() - 1)];
    format!(
        "min {:6.1}  avg {:6.1}  p50 {:6.1}  p95 {:6.1}  max {:6.1}",
        v[0],
        avg,
        p50,
        p95,
        v[v.len() - 1]
    )
}

fn half_to_f32(bits: u16) -> f32 {
    let sign = if bits & 0x8000 != 0 { -1.0 } else { 1.0 };
    let exp = ((bits >> 10) & 0x1F) as i32;
    let frac = (bits & 0x03FF) as f32;
    match exp {
        0 => sign * (frac / 1024.0) * 2f32.powi(-14),
        31 => {
            if frac == 0.0 {
                sign * f32::INFINITY
            } else {
                f32::NAN
            }
        }
        _ => sign * (1.0 + frac / 1024.0) * 2f32.powi(exp - 15),
    }
}

fn write_ppm(path: &Path, frame: &readback::Frame) -> Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let mut out = std::fs::File::create(path)?;
    write!(out, "P6\n{} {}\n255\n", frame.width, frame.height)?;
    let mut rgb = Vec::with_capacity((frame.width * frame.height * 3) as usize);
    for y in 0..frame.height {
        for x in 0..frame.width {
            let (r, g, b) = match frame.format {
                Format::Bgra8 => {
                    let p = frame.pixel(x, y);
                    (p[2], p[1], p[0])
                }
                Format::Rgba8 => {
                    let p = frame.pixel(x, y);
                    (p[0], p[1], p[2])
                }
                Format::Rgba16F => {
                    let p = frame.pixel(x, y);
                    let c: Vec<f32> = p
                        .chunks_exact(2)
                        .map(|v| half_to_f32(u16::from_le_bytes([v[0], v[1]])))
                        .collect();
                    (
                        (c[0].clamp(0.0, 1.0) * 255.0).round() as u8,
                        (c[1].clamp(0.0, 1.0) * 255.0).round() as u8,
                        (c[2].clamp(0.0, 1.0) * 255.0).round() as u8,
                    )
                }
            };
            rgb.push(r);
            rgb.push(g);
            rgb.push(b);
        }
    }
    out.write_all(&rgb)?;
    Ok(())
}
