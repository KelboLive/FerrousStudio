//! AUDIT-SUMMARY #25, the accounting question the measurement raised: why does a 16.6-66.4 MB
//! `MAP_READ` buffer not show up in the process's private bytes?
//!
//! ```text
//! cargo run -p ferrous-render --example readback_heap_probe
//! ```
//!
//! The answer is the D3D12 allocator's granularity. It places host-visible (`MAP_READ`) buffers in
//! one heap block of **64 MiB**; the *first* such buffer commits the whole block, and every later one
//! that fits costs nothing more. The probe creates a device and then, in order:
//!
//! 1. two **208-byte** read-back buffers (the compositor's per-slot timestamp reads, which exist in
//!    both the eager and the lazy build when the adapter has timestamps) - they commit the block;
//! 2. two 1080p BGRA slots (16.59 MB = 2 x 7680 x 1080) - which then cost **0** more;
//! 3. two 4K BGRA slots (66.36 MB) - a second block;
//! 4. a touched 64 MiB heap vector, as the control that the metric does see ordinary memory.
//!
//! That is why `readback_slots` reports ~0 MB of private bytes saved: the block the two slots live in
//! was already committed for the timestamp reads. The slots' own 16.6/29.5/66.4 MB are real
//! allocation *capacity* inside it (and at 4K they fill 63.3 of its 64 MiB), and a compositor built
//! without timestamps would commit the block with its first read-back of any kind.

use ferrous_render::wgpu;

#[repr(C)]
#[derive(Default, Clone, Copy)]
struct Counters {
    cb: u32,
    page_faults: u32,
    peak_working_set: usize,
    working_set: usize,
    quota_peak_paged: usize,
    quota_paged: usize,
    quota_peak_nonpaged: usize,
    quota_nonpaged: usize,
    pagefile: usize,
    peak_pagefile: usize,
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetCurrentProcess() -> *mut core::ffi::c_void;
    fn K32GetProcessMemoryInfo(
        process: *mut core::ffi::c_void,
        counters: *mut Counters,
        cb: u32,
    ) -> i32;
}

/// Process private bytes (the commit charge), in MB.
fn mem() -> f64 {
    let cb = std::mem::size_of::<Counters>() as u32;
    let mut c = Counters {
        cb,
        ..Default::default()
    };
    // SAFETY: the current-process pseudo-handle, a struct sized by its own `cb`, and the API's own
    // return code.
    let _ = unsafe { K32GetProcessMemoryInfo(GetCurrentProcess(), &mut c, cb) };
    c.pagefile as f64 / 1e6
}

fn make(device: &wgpu::Device, size: u64) -> wgpu::Buffer {
    device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("readback probe"),
        size,
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    })
}

fn main() {
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
        backends: wgpu::Backends::DX12,
        flags: wgpu::InstanceFlags::default(),
        memory_budget_thresholds: Default::default(),
        backend_options: Default::default(),
        display: None,
    });
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        force_fallback_adapter: false,
        compatible_surface: None,
        ..Default::default()
    }))
    .expect("a DX12 adapter");
    let (device, _queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        label: Some("readback probe"),
        ..Default::default()
    }))
    .expect("a device");
    let after_device = mem();

    let _ts = [make(&device, 208), make(&device, 208)];
    let after_ts = mem();
    let _slots_1080 = make(&device, 2 * 7680 * 1080);
    let after_1080 = mem();
    let _slots_4k = make(&device, 2 * 15360 * 2160);
    let after_4k = mem();

    let before_ballast = mem();
    let mut ballast = vec![7u8; 64 << 20];
    for chunk in ballast.chunks_mut(4096) {
        chunk[0] = 1;
    }
    let after_ballast = mem();
    drop(ballast);

    println!(
        "readback_heap_probe on {} ({:?})",
        adapter.get_info().name,
        adapter.get_info().backend
    );
    println!("  after device:                {after_device:8.2} MB");
    println!(
        "  + 2 x 208 B ts read buffers: {:+.2} MB -> {after_ts:.2} (the 64 MiB block)",
        after_ts - after_device
    );
    println!(
        "  + 2 x 1080p BGRA slots:      {:+.2} MB -> {after_1080:.2} (16.59 MB, inside the block)",
        after_1080 - after_ts
    );
    println!(
        "  + 2 x 4K BGRA slots:         {:+.2} MB -> {after_4k:.2} (66.36 MB, a second block)",
        after_4k - after_1080
    );
    println!(
        "  + touched 64 MiB heap:       {:+.2} MB (control; expect ~67.1)",
        after_ballast - before_ballast
    );
}
