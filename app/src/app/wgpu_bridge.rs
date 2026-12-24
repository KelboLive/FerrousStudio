//! The wgpu 30 → 31 bridge between the egui window and the compositor.
//!
//! `eframe` 0.38 pins its wgpu backend to wgpu 30 (`egui-wgpu` 0.38.1 depends on `wgpu ^30`), while
//! `ferrous-render` uses wgpu 31. The two versions are distinct types, so the window's device and
//! the compositor's preview texture cannot be passed across the boundary directly. This module
//! bridges both directions over the raw D3D12 handles, which are the same COM objects regardless
//! of the wgpu version that wrapped them:
//!
//! - [`window_device_as_render`] takes the window's raw `ID3D12Device`/`ID3D12CommandQueue` (wgpu
//!   30) and re-wraps them as wgpu-31 `Device`/`Queue`, so the compositor draws on the window's
//!   device and the preview stays a zero-upload loan (the S1 invariant).
//! - [`preview_texture_as_egui`] takes the compositor's wgpu-31 preview `Texture`, clones its raw
//!   `ID3D12Resource` and re-wraps it as a wgpu-30 `TextureView` for egui, so the window samples
//!   the compositor's own texture instead of an uploaded copy.
//!
//! Both directions are the same shape `ferrous-render`'s `shared.rs` already uses in-crate
//! (`texture_from_raw` → `create_texture_from_hal`), so the pattern is proven.

use ferrous_render::wgpu as render_wgpu;

/// Re-wraps the window's raw D3D12 device and queue as wgpu-31 `Device`/`Queue` (the types
/// `ferrous_render` uses), so the compositor can draw on the window's device.
///
/// The raw handles come from the window's wgpu-30 device/queue via `as_hal`; the wgpu-31 adapter
/// they are matched against is created fresh and only used to reach the hal-31 adapter and its
/// `device_from_raw`. `device_from_raw` checks the device's adapter LUID against the adapter's,
/// requires a direct queue created on that device, and takes ownership of the raw references
/// (releasing them on drop), so a mismatched adapter errors out and the caller falls back to the
/// compositor's own device.
///
/// # Safety
///
/// The raw device/queue must be from the same D3D12 runtime (same Agility SDK) as the adapter
/// they are matched against, and the features/limits passed must be supported by that adapter.
/// Both hold here: the adapter is created from the same process's D3D12 runtime, and the
/// features/limits are the adapter's own.
#[cfg(windows)]
pub(super) fn window_device_as_render(
    raw_device: windows::Win32::Graphics::Direct3D12::ID3D12Device,
    raw_queue: windows::Win32::Graphics::Direct3D12::ID3D12CommandQueue,
) -> Option<(
    render_wgpu::Adapter,
    render_wgpu::Device,
    render_wgpu::Queue,
)> {
    // A fresh wgpu-31 instance, used only to reach the hal-31 adapter. The instance is dropped
    // after the device is wrapped; the wrapped device/queue keep their own references. DX12 only:
    // the window's device is DX12 (the caller checks), and the default backend list would also
    // allow Vulkan, so `request_adapter` could return a Vulkan adapter that `device_from_raw`
    // cannot wrap — pinning to DX12 makes the match deterministic.
    let mut descriptor = render_wgpu::InstanceDescriptor::new_without_display_handle();
    descriptor.backends = render_wgpu::Backends::DX12;
    let instance = render_wgpu::Instance::new(descriptor);
    let runtime = tokio::runtime::Builder::new_current_thread().build().ok()?;
    let adapter = runtime
        .block_on(
            instance.request_adapter(&render_wgpu::RequestAdapterOptions {
                power_preference: render_wgpu::PowerPreference::HighPerformance,
                ..Default::default()
            }),
        )
        .ok()?;
    if adapter.get_info().backend != render_wgpu::Backend::Dx12 {
        return None;
    }
    // SAFETY: the adapter is from the DX12 backend, so `as_hal` returns its hal-31 adapter.
    let hal_adapter = unsafe { adapter.as_hal::<render_wgpu::hal::api::Dx12>() }?;
    // SAFETY: the raw device/queue were created by this process's D3D12 runtime (the same one the
    // adapter uses), and the features/limits are the adapter's own, which the raw device supports.
    let open = unsafe {
        hal_adapter.device_from_raw(
            raw_device,
            raw_queue,
            adapter.features(),
            &adapter.limits(),
            &render_wgpu::MemoryHints::default(),
        )
    }
    .ok()?;
    // SAFETY: the hal device was created from this adapter's raw handle, and the descriptor's
    // features are a subset of the device's supported features (they are the adapter's own).
    let (device, queue) = unsafe {
        adapter.create_device_from_hal::<render_wgpu::hal::api::Dx12>(
            open,
            &render_wgpu::DeviceDescriptor {
                required_features: adapter.features(),
                required_limits: adapter.limits(),
                ..Default::default()
            },
        )
    }
    .ok()?;
    Some((adapter, device, queue))
}

/// Re-wraps the compositor's wgpu-31 preview texture as a wgpu-30 `TextureView` for egui.
///
/// The raw `ID3D12Resource` is cloned (AddRef) from the wgpu-31 texture and re-wrapped as a
/// hal-30 texture, then as a wgpu-30 `Texture` and `TextureView`. The wgpu-30 view holds the
/// texture by value (refcounted), and the hal-30 texture owns the cloned COM handle, so the view
/// keeps the resource alive for as long as egui samples it. The engine keeps the original wgpu-31
/// texture alive in `shared.window_preview`, so the chain is sound.
///
/// The descriptor is reconstructed from the texture's own accessors (format, size, dimension,
/// mips, samples) and its usage is the preview's known set (`RENDER_ATTACHMENT | TEXTURE_BINDING |
/// COPY_SRC | COPY_DST`), which is a superset of what egui needs to sample it. `initial_state` is `COLOR_TARGET`: the
/// compositor draws the preview with `LoadOp::Load`/`StoreOp::Store`, so after its pass the
/// driver-side state is `COLOR_TARGET`, which is the source state the first barrier egui-wgpu
/// emits needs.
///
/// # Safety
///
/// The hal-30 texture must be created from the wgpu-30 device's raw handle (the same COM device
/// the window uses), must respect the descriptor, and must be initialized. All hold: the resource
/// was created on this device, the descriptor is sourced from the texture itself, and the
/// compositor has already drawn into it.
#[cfg(windows)]
pub(super) fn preview_texture_as_egui(
    device: &eframe::wgpu::Device,
    texture: &render_wgpu::Texture,
) -> Option<eframe::wgpu::TextureView> {
    // SAFETY: the texture is from the DX12 backend, so `as_hal` returns its hal-31 texture.
    let hal_texture = unsafe { texture.as_hal::<render_wgpu::hal::api::Dx12>() }?;
    // Clone the COM handle (AddRef): hal-30 `texture_from_raw` takes the resource by value.
    let resource = unsafe { hal_texture.raw_resource().clone() };
    let format = transmute_format(texture.format());
    // `Extent3d` and `TextureDimension` are distinct types in wgpu-types 30 vs 31, so they are
    // reconstructed field-by-field / variant-by-variant rather than passed through. The preview is
    // a single-layer D2 texture, but the conversions handle all variants for robustness.
    let size31 = texture.size();
    let size = eframe::wgpu::Extent3d {
        width: size31.width,
        height: size31.height,
        depth_or_array_layers: size31.depth_or_array_layers,
    };
    let dimension = match texture.dimension() {
        render_wgpu::TextureDimension::D1 => eframe::wgpu::TextureDimension::D1,
        render_wgpu::TextureDimension::D2 => eframe::wgpu::TextureDimension::D2,
        render_wgpu::TextureDimension::D3 => eframe::wgpu::TextureDimension::D3,
    };
    // SAFETY: the resource was created on this device with exactly the size/format/mip/sample
    // count in `desc`, and the compositor has already drawn into it (it is initialized).
    let hal_texture = unsafe {
        eframe::wgpu::hal::dx12::Device::texture_from_raw(
            resource,
            format,
            dimension,
            size,
            texture.mip_level_count(),
            texture.sample_count(),
        )
    };
    let desc = eframe::wgpu::TextureDescriptor {
        label: Some("window preview"),
        size,
        mip_level_count: texture.mip_level_count(),
        sample_count: texture.sample_count(),
        dimension,
        format,
        usage: eframe::wgpu::TextureUsages::RENDER_ATTACHMENT
            | eframe::wgpu::TextureUsages::TEXTURE_BINDING
            | eframe::wgpu::TextureUsages::COPY_SRC
            | eframe::wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    };
    // SAFETY: the hal texture was created from this device's raw handle, respects `desc`, and is
    // initialized. `initial_state` is `COLOR_TARGET`, the driver-side state after the compositor's
    // `StoreOp::Store` pass.
    let texture = unsafe {
        device.create_texture_from_hal::<eframe::wgpu::hal::api::Dx12>(
            hal_texture,
            &desc,
            eframe::wgpu::TextureUses::COLOR_TARGET,
        )
    };
    Some(texture.create_view(&Default::default()))
}

/// Converts a wgpu-31 `TextureFormat` to the wgpu-30 `TextureFormat`.
///
/// The two enums are byte-identical (same `#[repr(C)]`, same 93 variants in the same order, no
/// explicit discriminants — verified against the registry sources), so a transmute with a size
/// debug_assert is safe.
#[inline]
fn transmute_format(format: render_wgpu::TextureFormat) -> eframe::wgpu::TextureFormat {
    debug_assert_eq!(
        std::mem::size_of::<render_wgpu::TextureFormat>(),
        std::mem::size_of::<eframe::wgpu::TextureFormat>()
    );
    unsafe { std::mem::transmute(format) }
}
