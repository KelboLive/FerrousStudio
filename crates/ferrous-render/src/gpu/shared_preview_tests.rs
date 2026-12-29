//! Shared preview GPU tests: compose a known pattern, read it back on a second
//! D3D11 device, and assert byte-for-byte parity (the spike's verifier shape).
//!
//! These tests verify that the GPU compositor produces identical output when
//! read back on a different device (the shared preview path). This is critical
//! for the preview feature where the UI reads back GPU output on a separate device.

// ---------------------------------------------------------------------------
// Shared preview GPU test: compose a known pattern, read it back on a second
// D3D11 device, and assert byte-for-byte parity (the spike's verifier shape).
// ---------------------------------------------------------------------------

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
    let adapter = match pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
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
    let Some((adapter, device, queue)) = preview_test_device("ferrous-shared-preview-test") else {
        return;
    };
    let mut compositor =
        match GpuCompositor::from_device(&adapter, device, queue, W, H, false, None) {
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
                    std::slice::from_raw_parts(message.pDescription, message.DescriptionByteLength)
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
        eprintln!("note: ID3D12InfoQueue is unavailable; parity checked without the debug layer");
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
    let mut compositor =
        match GpuCompositor::from_device(&adapter, device, queue, W, H, false, None) {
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

/// R13's ordering invariant, measured the way a consumer sees it.
///
/// A pipelined program frame is published into ring slot P and stays in flight in read-back slot
/// S. One frame later an auxiliary composition of a different picture runs on the same
/// compositor (a multiview thumbnail, a source projector, the studio pane's CPU fallback). It
/// overwrites the *canvas* — that is safe, because the program frame's read-back
/// `copy_texture_to_buffer` was enqueued in the same submit as its compose, and one D3D12 queue
/// runs submissions in order, so those pixels were copied before the auxiliary compose's first
/// write. What is not safe is the read-back slot, which is why the auxiliary compose draws into
/// the slot the pipeline is not holding (`compose_into_sprites`, `1 - pending`).
///
/// Both publications are then read back through a second (D3D11) device, exactly as the Qt pane
/// reads them, and must still be their own pictures; and the next pipelined call must hand back
/// the program frame, not the auxiliary one.
#[test]
fn an_auxiliary_compose_leaves_the_pipelined_slot_and_frame_intact() {
    let Some((adapter, device, queue)) = preview_test_device("ferrous-shared-alternating-test")
    else {
        return;
    };
    let mut compositor =
        match GpuCompositor::from_device(&adapter, device, queue, W, H, false, None) {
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

    let program = pattern_frame(0);
    let aux = VideoFrame::solid(W, H, [10, 200, 30, 255]);
    let program_layer = [Layer {
        frame: &program,
        transform: Transform::default(),
        filters: &[],
    }];
    let aux_layer = [Layer {
        frame: &aux,
        transform: Transform::default(),
        filters: &[],
    }];

    // Prime, then one steady pipelined frame: the program picture is published and the same
    // picture is left in flight in the other read-back slot.
    compositor.set_shared_preview_live(true);
    let _ = compositor.compose_pipelined(&program_layer, Vec::new(), false);
    let _ = compositor.compose_pipelined(&program_layer, Vec::new(), false);
    let program_meta = compositor.shared_preview().expect("program slot published");

    // The auxiliary composition, one frame later, on the same compositor.
    let aux_frame = compositor.compose_into(&aux_layer, Vec::new(), false);
    assert_eq!(
        &aux_frame.data[..4],
        &[10, 200, 30, 255],
        "the aux compose returns its own picture"
    );
    let aux_meta = compositor.shared_preview().expect("aux slot published");
    assert_ne!(
        program_meta.slot, aux_meta.slot,
        "the aux compose published the slot the program still holds"
    );

    // Both slots, read the way a consumer reads them.
    let read_slot = |meta: &crate::SharedPreview, expected: &VideoFrame| {
        let reader = D3d11Readback::new(
            luid_from_i64(meta.luid),
            HANDLE(meta.handle as *mut _),
            HANDLE(meta.fence_handle as *mut _),
        )
        .expect("open the shared slot on D3D11");
        let (pitch, pixels) = reader
            .read(meta.signal_value)
            .expect("wait, copy and map the shared frame");
        let mut mismatched = 0usize;
        for y in 0..H {
            for x in 0..W {
                let want = &expected.data[((y * W + x) * 4) as usize..][..4];
                if want != D3d11Readback::pixel(&pixels, pitch, x, y) {
                    mismatched += 1;
                }
            }
        }
        reader.release(meta.free_value).expect("release the slot");
        mismatched
    };
    assert_eq!(
        read_slot(&program_meta, &program),
        0,
        "the program's published slot changed under the auxiliary compose"
    );
    assert_eq!(
        read_slot(&aux_meta, &aux_frame),
        0,
        "the auxiliary publication is not its own picture"
    );

    // The frame in flight survived: the next program frame hands back the program picture.
    let (returned, current) = compositor.compose_pipelined(&program_layer, Vec::new(), false);
    assert!(!current, "it is still the frame recorded last time");
    assert_eq!(
        returned.data, program.data,
        "the pipeline handed back the auxiliary picture instead of the program frame"
    );
    compositor.disable_shared_preview();
}

/// The consumer holds slot 0 past its first frame. After the other two slots cycle, the
/// producer must stage a GPU wait on slot 0's `free_value` instead of reusing the texture.
/// Signalling free then lets the queued frame complete and the slot is reused with new values.
#[test]
fn shared_preview_reuse_waits_for_the_consumer_free_value() {
    let Some((adapter, device, queue)) = preview_test_device("ferrous-shared-fence-test") else {
        return;
    };
    let mut compositor =
        match GpuCompositor::from_device(&adapter, device, queue, W, H, false, None) {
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
        let _out = compositor.compose_into(&hold_layer(4.0 + i as f32 * 4.0), Vec::new(), false);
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
            match GpuCompositor::from_device(&adapter, device, queue, W, H, false, None) {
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
        let Some((adapter, device, queue)) = preview_test_device("ferrous-teardown-test") else {
            return;
        };
        let compositor = match GpuCompositor::from_device(&adapter, device, queue, W, H, lent, None)
        {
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
fn filtered_layer<'a>(frame: &'a VideoFrame, plan: &'a [crate::filters::GpuFilter]) -> Layer<'a> {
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
    let mut compositor =
        match GpuCompositor::from_device(&adapter, device, queue, W, H, false, None) {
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
    let mut vertical =
        match GpuCompositor::from_device(&adapter, device, queue, VW, VH, false, None) {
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
    if let Ok(main) = GpuCompositor::from_device(&adapter, device, queue, W, H, false, None) {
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
    let mut compositor =
        match GpuCompositor::from_device(&adapter, device, queue, W, H, false, None) {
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
    let mut compositor =
        match GpuCompositor::from_device(&adapter, device, queue, W, H, false, None) {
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
    let mut compositor =
        match GpuCompositor::from_device(&adapter, device, queue, W, H, false, None) {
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
    let mut compositor =
        match GpuCompositor::from_device(&adapter, device, queue, W, H, false, None) {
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
    let mut g = match GpuCompositor::from_device(&adapter, device, queue, W, H, false, None) {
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
    let mut compositor =
        match GpuCompositor::from_device(&adapter, device, queue, W, H, false, None) {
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
    let mut compositor =
        match GpuCompositor::from_device(&adapter, device, queue, W, H, false, None) {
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
    let mut before = match GpuCompositor::from_device(&adapter, device, queue, W, H, true, None) {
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
    let mut after = match GpuCompositor::from_device(&adapter, device, queue, W, H, false, None) {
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
    let mut compositor =
        match GpuCompositor::from_device(&adapter, device, queue, W, H, false, None) {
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
    let mut compositor =
        match GpuCompositor::from_device(&adapter, device, queue, W, H, false, None) {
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
    let mut compositor =
        match GpuCompositor::from_device(&adapter, device, queue, W, H, false, None) {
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
    let mut compositor =
        match GpuCompositor::from_device(&adapter, device, queue, W, H, false, None) {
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

/// Two distinct tiles: `a` in cell 0, `b` in cell 1.
fn tile_tables<'a>(a: &'a VideoFrame, b: &'a VideoFrame) -> [Vec<Layer<'a>>; 2] {
    [tile_layer(a, 0.0), tile_layer(b, 64.0)]
}

/// The two tiles of [`tile_tables`], one per cell.
fn sheet_tiles<'a>(layers: &'a [Vec<Layer<'a>>; 2]) -> [MultiviewTile<'a>; 2] {
    [
        MultiviewTile {
            index: 0,
            cell: [0, 0, TILE.0, TILE.1],
            serial: 0,
            layers: &layers[0],
        },
        MultiviewTile {
            index: 1,
            cell: [64, 0, TILE.0, TILE.1],
            serial: 0,
            layers: &layers[1],
        },
    ]
}

/// The window's own view of the sheet: on a compositor the window lent its device to, the slot
/// the sheet last published comes back as a texture the shell samples as it is (no read-back,
/// no copy), under a generation that moves when the ring rotates. A withdrawn grid hands out
/// nothing, which is the "closing the grid stops publication" half of the engine's hook.
#[test]
fn the_window_multiview_sheet_is_the_published_slot() {
    let Some((adapter, device, queue)) = preview_test_device("ferrous-mv-window") else {
        return;
    };
    // The window's side of the same device: this test reads the texture back the way the
    // shell would sample it, to prove the picture arrived.
    let (window_device, window_queue) = (device.clone(), queue.clone());
    let mut compositor = match GpuCompositor::from_device(&adapter, device, queue, W, H, true, None)
    {
        Ok(compositor) => compositor,
        Err(error) => {
            eprintln!("skip window-sheet test: {error:#}");
            return;
        }
    };
    if compositor.shared_preview_supported().is_err() {
        eprintln!("skip window-sheet test: not Direct3D 12");
        return;
    }
    assert!(
        compositor.on_window_device(),
        "the compositor runs on the window's device"
    );
    assert!(
        compositor.window_multiview_sheet().is_none(),
        "no sheet, no window texture"
    );
    compositor
        .enable_multiview_sheet(SHEET, SharedPreviewFormat::Bgra8, 1)
        .expect("sheet ring");
    assert!(
        compositor.window_multiview_sheet().is_none(),
        "an empty ring is not a picture"
    );

    let a = VideoFrame::solid(TILE.0, TILE.1, [10, 20, 30, 255]);
    let b = VideoFrame::solid(TILE.0, TILE.1, [40, 50, 60, 255]);
    let layers = tile_tables(&a, &b);
    let ta = sheet_tiles(&layers);
    let first = compositor
        .compose_multiview_sheet(&ta)
        .expect("the sheet published");
    let (texture, generation) = compositor
        .window_multiview_sheet()
        .expect("the window's sheet");
    assert_eq!((texture.width(), texture.height()), SHEET);
    assert_eq!(texture.format(), wgpu::TextureFormat::Bgra8Unorm);

    // Read the sheet as the window's shader would: one texture, one uv per cell.
    let read = |texture: &wgpu::Texture| -> (u32, Vec<u8>) {
        let padded = (texture.width() * 4).div_ceil(256).max(1) * 256;
        let buffer = window_device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("window sheet read-back"),
            size: u64::from(padded) * u64::from(texture.height()),
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut enc = window_device.create_command_encoder(&Default::default());
        enc.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo {
                texture,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyBufferInfo {
                buffer: &buffer,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(padded),
                    rows_per_image: Some(texture.height()),
                },
            },
            wgpu::Extent3d {
                width: texture.width(),
                height: texture.height(),
                depth_or_array_layers: 1,
            },
        );
        window_queue.submit([enc.finish()]);
        buffer.slice(..).map_async(wgpu::MapMode::Read, |_| {});
        let _ = window_device.poll(wgpu::PollType::wait_indefinitely());
        let data = buffer
            .slice(..)
            .get_mapped_range()
            .expect("the sheet's pixels")
            .to_vec();
        (padded, data)
    };
    let pixel = |padded: u32, data: &[u8], x: u32, y: u32| -> [u8; 4] {
        let at = (y * padded + x * 4) as usize;
        [data[at], data[at + 1], data[at + 2], data[at + 3]]
    };
    let (pitch, data) = read(&texture);
    assert_eq!(pixel(pitch, &data, 4, 4), [10, 20, 30, 255], "cell 0");
    assert_eq!(pixel(pitch, &data, 124, 4), [40, 50, 60, 255], "cell 1");

    // The ring rotates three canvases, so the window re-points on the publishes that land in a
    // new slot; a still sheet publishes nothing and keeps the texture it already has.
    let second = compositor.compose_multiview_sheet(&ta).expect("published");
    let (_, generation2) = compositor.window_multiview_sheet().expect("sheet");
    assert_ne!(second.slot, first.slot, "the ring moved on");
    assert_ne!(
        generation2, generation,
        "a new slot is a new window texture"
    );
    let third = compositor.compose_multiview_sheet(&ta).expect("published");
    let (_, generation3) = compositor.window_multiview_sheet().expect("sheet");
    assert_ne!(generation3, generation2);
    let fourth = compositor.compose_multiview_sheet(&ta).expect("published");
    assert_eq!(
        (fourth.slot, fourth.serial),
        (third.slot, third.serial),
        "every slot holds the still sheet: nothing is drawn and the last picture stands"
    );
    assert_eq!(
        compositor.window_multiview_sheet().expect("sheet").1,
        generation3,
        "a still sheet keeps the window's texture and generation"
    );

    // A changed tile lands in the next slot: same texture object, new pixels, new generation.
    let b2 = VideoFrame::solid(TILE.0, TILE.1, [90, 91, 92, 255]);
    let layers2 = tile_tables(&a, &b2);
    let tb2 = sheet_tiles(&layers2);
    let changed = compositor.compose_multiview_sheet(&tb2).expect("published");
    let (texture4, generation4) = compositor.window_multiview_sheet().expect("sheet");
    assert_ne!(generation4, generation3);
    assert_ne!(changed.slot, third.slot);
    let (pitch4, data4) = read(&texture4);
    assert_eq!(
        pixel(pitch4, &data4, 4, 4),
        [10, 20, 30, 255],
        "cell 0 kept its pixels in the new slot"
    );
    assert_eq!(
        pixel(pitch4, &data4, 124, 4),
        [90, 91, 92, 255],
        "cell 1 is the changed tile"
    );

    // Closing the grid retires the ring; nothing is handed out any more.
    compositor.disable_multiview_sheet();
    assert!(compositor.multiview_sheet().is_none());
    assert!(
        compositor.window_multiview_sheet().is_none(),
        "a closed grid publishes nothing to the window"
    );
}

/// The gating: a compositor with a device of its own publishes the sheet exactly as before, but
/// has no window texture to hand out — the shell then falls back to the programme picture.
#[test]
fn the_window_multiview_sheet_needs_the_window_device() {
    let Some((adapter, device, queue)) = preview_test_device("ferrous-mv-own-device") else {
        return;
    };
    let mut compositor =
        match GpuCompositor::from_device(&adapter, device, queue, W, H, false, None) {
            Ok(compositor) => compositor,
            Err(error) => {
                eprintln!("skip own-device sheet test: {error:#}");
                return;
            }
        };
    if compositor.shared_preview_supported().is_err() {
        eprintln!("skip own-device sheet test: not Direct3D 12");
        return;
    }
    assert!(!compositor.on_window_device());
    compositor
        .enable_multiview_sheet(SHEET, SharedPreviewFormat::Bgra8, 1)
        .expect("sheet ring");
    let a = VideoFrame::solid(TILE.0, TILE.1, [1, 2, 3, 255]);
    let b = VideoFrame::solid(TILE.0, TILE.1, [4, 5, 6, 255]);
    let layers = tile_tables(&a, &b);
    let ta = sheet_tiles(&layers);
    assert!(
        compositor.compose_multiview_sheet(&ta).is_some(),
        "the ring itself publishes"
    );
    assert!(
        compositor.window_multiview_sheet().is_none(),
        "a device of its own leaves the window nothing to sample"
    );
}

// -----------------------------------------------------------------------
// R2b: nothing may skip a publication copy unless the slot already holds the picture.
// -----------------------------------------------------------------------

/// A layer in its default placement, for the scenes below.
fn bg_layer(f: &VideoFrame) -> Layer<'_> {
    Layer {
        frame: f,
        transform: Transform::default(),
        filters: &[],
    }
}

/// The predicate on its own: only the exact same picture may skip. Every other answer
/// (no entry, an older generation, a resize, a format change) copies.
#[test]
fn the_publication_skip_predicate_only_accepts_the_same_picture() {
    let now = SlotContent {
        generation: 7,
        size: (1920, 1080),
        format: CANVAS_FORMAT,
    };
    assert!(
        !may_skip_publication(None, now),
        "a slot with no entry must copy"
    );
    assert!(
        may_skip_publication(Some(now), now),
        "the same picture skips"
    );
    assert!(
        !may_skip_publication(
            Some(SlotContent {
                generation: 6,
                ..now
            }),
            now
        ),
        "an older picture must copy"
    );
    assert!(
        !may_skip_publication(
            Some(SlotContent {
                size: (1280, 720),
                ..now
            }),
            now
        ),
        "a different canvas size must copy"
    );
    assert!(
        !may_skip_publication(
            Some(SlotContent {
                format: wgpu::TextureFormat::Rgba8Unorm,
                ..now
            }),
            now
        ),
        "a different slot format must copy"
    );
}

/// Compose `layers` once and require the canvas generation to move (or not) by exactly one.
fn generation_step(
    g: &mut GpuCompositor,
    layers: &[Layer<'_>],
    sprites: &[crate::Sprite],
    what: &str,
    bump: bool,
) {
    let before = g.canvas_generation;
    g.compose_into_sprites(layers, sprites, Vec::new(), false);
    if bump {
        assert_eq!(
            g.canvas_generation,
            before + 1,
            "{what}: must bump the canvas generation exactly once"
        );
    } else {
        assert_eq!(
            g.canvas_generation, before,
            "{what}: must not bump the canvas generation"
        );
    }
}

/// The enumerated bump list: every path that can change the canvas picture moves
/// `canvas_generation` by exactly one, and a frame that changes nothing leaves it alone. Each
/// listed path is a step below; a path that stops calling `canvas_changed` fails here.
#[test]
fn the_canvas_generation_bumps_for_every_path_that_changes_the_picture() {
    let Some((adapter, device, queue)) = preview_test_device("ferrous-canvas-generation") else {
        return;
    };
    let mut g = match GpuCompositor::from_device(&adapter, device, queue, W, H, false, None) {
        Ok(compositor) => compositor,
        Err(error) => {
            eprintln!("skip canvas generation test: {error:#}");
            return;
        }
    };
    let bg = VideoFrame::solid(W, H, [16, 24, 32, 255]);
    let red = VideoFrame::solid(16, 16, [200, 40, 40, 255]);
    let green = VideoFrame::solid(16, 16, [40, 200, 40, 255]);
    let cursor = VideoFrame::solid(2, 2, [255, 255, 255, 255]);
    let at = |x: f32, y: f32| Transform {
        x,
        y,
        ..Transform::default()
    };
    let cursor_sprite = |x: f32, invert: bool| crate::Sprite {
        after: 1,
        frame: cursor.clone(),
        transform: at(x, 4.0),
        invert,
    };
    let filtered = [crate::filters::GpuFilter::ColorCorrection {
        gamma: 1.0,
        contrast: 1.0,
        brightness: 1.1,
        saturation: 1.0,
        hue_shift: 0.0,
        opacity: 1.0,
    }];

    // 1. The first frame has no history: the canvas has never held this picture.
    generation_step(
        &mut g,
        &[bg_layer(&bg), bg_layer(&red)],
        &[],
        "first frame",
        true,
    );
    // 2. The same picture again: nothing changed, so nothing may be invalidated.
    generation_step(
        &mut g,
        &[bg_layer(&bg), bg_layer(&red)],
        &[],
        "identical frame",
        false,
    );
    // 3. A damaged/partial update: the same slot, a new source picture.
    generation_step(
        &mut g,
        &[bg_layer(&bg), bg_layer(&green)],
        &[],
        "a source change",
        true,
    );
    // 4. A placement change inside the canvas.
    generation_step(
        &mut g,
        &[
            bg_layer(&bg),
            Layer {
                frame: &green,
                transform: at(20.0, 12.0),
                filters: &[],
            },
        ],
        &[],
        "a transform change",
        true,
    );
    // 5. A filter plan change.
    generation_step(
        &mut g,
        &[
            bg_layer(&bg),
            Layer {
                frame: &green,
                transform: at(20.0, 12.0),
                filters: &filtered,
            },
        ],
        &[],
        "a filter change",
        true,
    );
    // 6. A sprite appears or moves (the cursor is not a layer).
    generation_step(
        &mut g,
        &[bg_layer(&bg), bg_layer(&red)],
        &[cursor_sprite(4.0, false)],
        "a sprite appears",
        true,
    );
    generation_step(
        &mut g,
        &[bg_layer(&bg), bg_layer(&red)],
        &[cursor_sprite(40.0, false)],
        "a sprite moves",
        true,
    );
    // 7. The sprite's blend changes (a monochrome cursor's invert flag).
    generation_step(
        &mut g,
        &[bg_layer(&bg), bg_layer(&red)],
        &[cursor_sprite(40.0, true)],
        "a sprite blend change",
        true,
    );
    // 8. A layer count change.
    generation_step(
        &mut g,
        &[bg_layer(&bg), bg_layer(&red), bg_layer(&green)],
        &[cursor_sprite(40.0, true)],
        "a layer added",
        true,
    );
    // 9. A transition mix: both scenes' layer sets are unchanged, but the canvas holds the mix.
    let from = vec![bg_layer(&bg), bg_layer(&red)];
    let to = vec![bg_layer(&bg), bg_layer(&green)];
    let before = g.canvas_generation;
    g.compose_transition(
        &from,
        &to,
        &TransitionKind::Fade,
        0.5,
        None,
        &[],
        Vec::new(),
        false,
    )
    .expect("the fade composes");
    assert_eq!(
        g.canvas_generation,
        before + 1,
        "a transition mix: must bump the canvas generation exactly once"
    );
    // 10. A compose into a canvas the last composition did not leave current (the transition
    //     left `canvas_fresh` false).
    generation_step(
        &mut g,
        &[bg_layer(&bg), bg_layer(&red)],
        &[],
        "a compose on a stale canvas",
        true,
    );
    // 11. A resize: the canvas texture, its size, and the picture all change.
    let before = g.canvas_generation;
    g.reconfigure(W * 2, H).expect("resize");
    assert_eq!(
        g.canvas_generation,
        before + 1,
        "a reconfigure: must bump the canvas generation exactly once"
    );
}

/// R2b's randomised proof. A tiling scene (static background, a moving box, a sprite, layer
/// toggles, still frames and a transition mix) runs through the real slot rotation. After every
/// publication **every** slot is read back through D3D11 and compared byte for byte: the slot
/// that was just published must hold this frame's picture, and every other slot must still hold
/// the picture it was last given. A skip that is not pixel-exact fails here.
#[test]
fn a_publication_skips_only_when_the_slot_already_holds_the_picture() {
    let Some((adapter, device, queue)) = preview_test_device("ferrous-r2b-property") else {
        return;
    };
    let mut g = match GpuCompositor::from_device(
        &adapter,
        device.clone(),
        queue.clone(),
        W,
        H,
        false,
        None,
    ) {
        Ok(compositor) => compositor,
        Err(error) => {
            eprintln!("skip R2b test: {error:#}");
            return;
        }
    };
    if let Err(reason) = g.shared_preview_supported() {
        eprintln!("skip R2b test: {reason}");
        return;
    }
    // The forced full compose of the same state, on the same device, every frame.
    let mut reference = GpuCompositor::from_device(&adapter, device, queue, W, H, false, None)
        .expect("reference compositor");
    reference.prefix_enabled = false;
    reference.damage_enabled = false;

    g.enable_shared_target(CanvasTarget::Program, SharedPreviewFormat::Bgra8)
        .expect("program ring");
    g.set_shared_target_live(Some(CanvasTarget::Program));

    let bg = VideoFrame::solid(W, H, [16, 24, 32, 255]);
    let logo = VideoFrame::solid(16, 16, [200, 60, 40, 255]);
    let box_ = VideoFrame::solid(16, 16, [40, 200, 60, 255]);
    let extra = VideoFrame::solid(8, 8, [220, 220, 40, 255]);
    let cursor = VideoFrame::solid(4, 4, [255, 255, 255, 255]);
    let at = |x: f32, y: f32| Transform {
        x,
        y,
        ..Transform::default()
    };

    let mut seed = 0x2545_f491_4f6c_dd1d_u64;
    let rand = |seed: &mut u64| {
        *seed ^= *seed << 13;
        *seed ^= *seed >> 7;
        *seed ^= *seed << 17;
        *seed
    };
    let mut box_at = (8.0f32, 8.0f32);
    let mut cursor_at = 4.0f32;
    let mut invert = false;
    let mut show_extra = false;
    let mut slot_ref: [Option<Arc<Vec<u8>>>; RING_SIZE] = [None, None, None];
    let mut slot_last: [Option<SharedPreview>; RING_SIZE] = [None, None, None];
    let mut readers: [Option<D3d11Readback>; RING_SIZE] = [None, None, None];
    let mut publications = 0u64;

    for step in 0..30 {
        // The last six frames change nothing at all: the steady-scene tail where every slot
        // already holds the picture and the copy must be skipped.
        if step < 24 {
            match rand(&mut seed) % 8 {
                // Move the box: a random damage rectangle (sometimes covering every tile, which
                // a full compose handles instead).
                0 | 1 => {
                    box_at = (
                        (rand(&mut seed) % u64::from(W - 16)) as f32,
                        (rand(&mut seed) % u64::from(H - 16)) as f32,
                    );
                }
                // Move the cursor: damage from a sprite, no layer key changes.
                2 => cursor_at = (rand(&mut seed) % u64::from(W - 4)) as f32,
                // Flip the cursor's blend.
                3 => invert = !invert,
                // Add or remove a layer (a layer count change: a full compose).
                4 => show_extra = !show_extra,
                // 5..7: no-op frames, so the same picture is published into the next slots.
                _ => {}
            }
        }
        let mut layers = vec![
            bg_layer(&bg),
            Layer {
                frame: &logo,
                transform: at(8.0, 8.0),
                filters: &[],
            },
            Layer {
                frame: &box_,
                transform: at(box_at.0, box_at.1),
                filters: &[],
            },
        ];
        if show_extra {
            layers.push(Layer {
                frame: &extra,
                transform: at(W as f32 - 12.0, 4.0),
                filters: &[],
            });
        }
        let sprites = vec![crate::Sprite {
            after: layers.len() - 1,
            frame: cursor.clone(),
            transform: at(cursor_at, H as f32 - 8.0),
            invert,
        }];

        // Every 7th frame is a transition: neither scene's layer set changes, but the canvas
        // holds a mix no damage rect describes.
        let frame = if step < 24 && step % 7 == 3 {
            let to = vec![
                bg_layer(&bg),
                Layer {
                    frame: &extra,
                    transform: at(0.0, 0.0),
                    filters: &[],
                },
            ];
            let full = reference
                .compose_transition(
                    &layers,
                    &to,
                    &TransitionKind::Fade,
                    0.5,
                    None,
                    &[],
                    Vec::new(),
                    false,
                )
                .expect("the reference fade composes");
            let mixed = g
                .compose_transition(
                    &layers,
                    &to,
                    &TransitionKind::Fade,
                    0.5,
                    None,
                    &[],
                    Vec::new(),
                    false,
                )
                .expect("the fade composes");
            assert_eq!(mixed.data, full.data, "step {step}: transition parity");
            mixed
        } else {
            let full = reference.compose_into_sprites(&layers, &sprites, Vec::new(), false);
            let frame = g.compose_into_sprites(&layers, &sprites, Vec::new(), false);
            assert_eq!(
                frame.data, full.data,
                "step {step}: the incremental path changed the picture"
            );
            frame
        };

        let published = g
            .shared_target(CanvasTarget::Program)
            .expect("every frame publishes");
        publications += 1;
        let slot = published.slot as usize;
        let reader = readers[slot].get_or_insert_with(|| slot_reader(&published));
        let (pitch, data) = read_slot(reader, &published);
        assert_slot_holds(
            pitch,
            &data,
            &frame.data,
            &format!("step {step}: slot {slot}"),
        );
        slot_ref[slot] = Some(frame.data.clone());
        slot_last[slot] = Some(published.clone());

        // Every other slot: still exactly the picture it was last given.
        for i in 0..RING_SIZE {
            if i == slot {
                continue;
            }
            let (Some(last), Some(expected)) = (slot_last[i].clone(), slot_ref[i].as_ref()) else {
                continue;
            };
            let reader = readers[i].get_or_insert_with(|| slot_reader(&last));
            let (pitch, data) = read_slot(reader, &last);
            assert_slot_holds(pitch, &data, expected, &format!("step {step}: slot {i}"));
        }
    }

    assert!(
        g.pipe.publication_skips > 0,
        "the still frames never took the skip this test exists to prove"
    );
    assert!(
        g.pipe.publication_copies > 0,
        "a picture that changed must still be copied"
    );
    assert!(
        g.pipe.publication_copies + g.pipe.publication_skips <= publications,
        "copies and skips are publications of the canvas"
    );
    eprintln!(
        "R2b property run: {publications} publications, {} copies, {} skips",
        g.pipe.publication_copies, g.pipe.publication_skips
    );
}

/// A side render draws its own picture into a slot of the program ring: that slot must not be
/// skippable until the program has copied a canvas picture into it again (R2b).
#[test]
fn a_side_render_into_the_program_ring_forbids_a_skip_into_its_slot() {
    let Some((adapter, device, queue)) = preview_test_device("ferrous-r2b-side") else {
        return;
    };
    let mut g = match GpuCompositor::from_device(&adapter, device, queue, W, H, false, None) {
        Ok(compositor) => compositor,
        Err(error) => {
            eprintln!("skip R2b side test: {error:#}");
            return;
        }
    };
    if let Err(reason) = g.shared_preview_supported() {
        eprintln!("skip R2b side test: {reason}");
        return;
    }
    g.enable_shared_target(CanvasTarget::Program, SharedPreviewFormat::Bgra8)
        .expect("program ring");
    g.set_shared_target_live(Some(CanvasTarget::Program));
    let a = VideoFrame::solid(16, 16, [200, 40, 40, 255]);
    let b = VideoFrame::solid(16, 16, [40, 40, 200, 255]);
    let bg = VideoFrame::solid(W, H, [16, 24, 32, 255]);

    // Two still program frames fill two slots with the same canvas picture.
    g.compose_into(&[bg_layer(&bg), bg_layer(&a)], Vec::new(), false);
    g.compose_into(&[bg_layer(&bg), bg_layer(&a)], Vec::new(), false);
    // A side render publishes a different picture into the next slot.
    let side = g
        .compose_side(CanvasTarget::Program, &[bg_layer(&bg), bg_layer(&b)])
        .expect("the side render publishes");
    let slot = side.slot as usize;
    assert_eq!(
        g.shared_rings[CanvasTarget::Program.index()]
            .as_ref()
            .expect("ring")
            .content[slot],
        None,
        "a side picture is not the canvas picture"
    );
    // The next program frames rotate through the ring: every slot still holding the canvas
    // picture skips, and the slot the side render filled must copy. (The program picture is
    // unchanged, so without the invalidation that frame would have been skipped too.)
    let mut landed = false;
    for attempt in 0..RING_SIZE {
        let copies = g.pipe.publication_copies;
        let skips = g.pipe.publication_skips;
        let frame = g.compose_into(&[bg_layer(&bg), bg_layer(&a)], Vec::new(), false);
        let published = g.shared_target(CanvasTarget::Program).expect("published");
        if published.slot as usize == slot {
            assert_eq!(
                g.pipe.publication_copies,
                copies + 1,
                "frame {attempt}: the side picture forced a copy"
            );
            assert_eq!(
                g.pipe.publication_skips, skips,
                "frame {attempt}: and a skip was not taken"
            );
            let reader = slot_reader(&published);
            let (pitch, data) = read_slot(&reader, &published);
            assert_slot_holds(pitch, &data, &frame.data, "the program picture");
            landed = true;
            break;
        }
        assert_eq!(
            g.pipe.publication_skips,
            skips + 1,
            "frame {attempt}: a slot that still holds the canvas picture skips"
        );
    }
    assert!(landed, "the ring never rotated back to the side slot");
}

fn slot_reader(published: &SharedPreview) -> D3d11Readback {
    D3d11Readback::new(
        luid_from_i64(published.luid),
        HANDLE(published.handle as *mut _),
        HANDLE(published.fence_handle as *mut _),
    )
    .expect("open the slot on D3D11")
}

/// Read a published slot and hand its lease back.
fn read_slot(reader: &D3d11Readback, published: &SharedPreview) -> (u32, Vec<u8>) {
    let (pitch, data) = reader.read(published.signal_value).expect("read the slot");
    reader.release(published.free_value).expect("free the slot");
    (pitch, data)
}

/// Byte-for-byte: every row of the slot equals every row of `expected` (tightly packed BGRA).
fn assert_slot_holds(pitch: u32, data: &[u8], expected: &[u8], what: &str) {
    let row = W as usize * 4;
    assert_eq!(expected.len(), row * H as usize, "{what}: reference size");
    for y in 0..H as usize {
        let got = &data[y * pitch as usize..][..row];
        assert_eq!(got, &expected[y * row..][..row], "{what}: row {y}");
    }
}

/// The window re-points its egui texture only when the generation it is handed differs from the
/// one it registered (`app/src/app/preview.rs::register_window_preview`). A rebuilt compositor
/// owns a preview texture egui has never seen, so the generation must never repeat: with a
/// per-compositor counter both compositors publish `1` and the pane keeps sampling the old
/// texture, which is a frozen preview. This pins the process-wide id.
#[test]
fn a_rebuilt_compositor_publishes_a_generation_egui_has_never_seen() {
    let Some((adapter, device, queue)) = preview_test_device("ferrous-window-gen-a") else {
        return;
    };
    let Some((adapter_b, device_b, queue_b)) = preview_test_device("ferrous-window-gen-b") else {
        return;
    };
    let mut first = match GpuCompositor::from_device(&adapter, device, queue, W, H, true, None) {
        Ok(compositor) => compositor,
        Err(error) => {
            eprintln!("skip window-generation test: {error:#}");
            return;
        }
    };
    // The re-spawn (`rebuild_compositors` after a settings change or a device loss): a second
    // compositor, as the engine builds it, on the device it was given next.
    let mut rebuilt =
        match GpuCompositor::from_device(&adapter_b, device_b, queue_b, W, H, true, None) {
            Ok(compositor) => compositor,
            Err(error) => {
                eprintln!("skip window-generation test: {error:#}");
                return;
            }
        };
    let frame = pattern_frame(16);
    let layers = [Layer {
        frame: &frame,
        transform: Transform::default(),
        filters: &[],
    }];
    let publish = |g: &mut GpuCompositor, width: u32| {
        g.set_preview_width(Some(width));
        let _ = g.compose(&layers);
        g.window_preview()
            .expect("an on-window preview after a compose")
    };

    let (texture, generation) = publish(&mut first, 64);
    // The same compositor at the same width reuses its pass, so the id the shell registered
    // still describes what is drawn: the registration must not churn every frame.
    let (again, generation_again) = publish(&mut first, 64);
    assert_eq!(texture.width(), again.width());
    assert_eq!(
        generation, generation_again,
        "an unchanged pass keeps its id"
    );

    // A new preview size is a new texture, so the shell has to re-point.
    let (resized, generation_resized) = publish(&mut first, 96);
    assert_ne!(resized.width(), texture.width());
    assert_ne!(
        generation_resized, generation,
        "a new preview texture is a new generation"
    );

    // The rebuilt compositor must not hand out a generation egui already registered.
    let (rebuilt_texture, rebuilt_generation) = publish(&mut rebuilt, 64);
    assert_ne!(
        rebuilt_generation, generation,
        "a rebuilt compositor repeated the generation the shell registered: the pane would keep \
             sampling the old texture"
    );
    assert_ne!(rebuilt_generation, generation_resized);
    assert_eq!(rebuilt_texture.width(), texture.width());
}
