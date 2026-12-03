//! The production-candidate piece: allocate a D3D12 texture that both wgpu and
//! another D3D11 device can reach, then wrap it for wgpu rendering.
//!
//! wgpu cannot export its own textures: its DX12 backend creates resources with
//! `D3D12_HEAP_FLAG_NONE`. So the app creates the resource, makes an NT shared
//! handle, and hands the same `ID3D12Resource` to wgpu through
//! `create_texture_from_hal`.
//!
//! The flags that make this legal and cheap:
//!
//! * `D3D12_HEAP_FLAG_SHARED` - creates an NT-shareable allocation.
//! * `D3D12_RESOURCE_FLAG_ALLOW_SIMULTANEOUS_ACCESS` - lets a second device
//!   read the resource, and makes D3D12 implicitly promote the texture from
//!   COMMON to RENDER_TARGET on first access and *decay back to COMMON* when
//!   the GPU work finishes. Without this resource flag, rendering to a COMMON
//!   texture is not a legal implicit promotion.
//!
//! Note: there is no `D3D12_HEAP_FLAG_ALLOW_SIMULTANEOUS_ACCESS` in D3D12.
//! Simultaneous access is a **resource** flag (`D3D12_RESOURCE_FLAGS`); the
//! heap only carries `D3D12_HEAP_FLAG_SHARED` (or `SHARED_CROSS_ADAPTER`).
//!
//! Because of the decay rule, the D3D11 consumer sees the pixels once the
//! producer's fence has been signalled, and the next wgpu frame needs no
//! explicit "back to COMMON" transition.

use anyhow::{bail, Context, Result};
use windows::core::{Interface, PCWSTR};
use windows::Win32::Foundation::{CloseHandle, GENERIC_ALL, HANDLE, LUID};
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_FORMAT, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_R16G16B16A16_FLOAT,
    DXGI_FORMAT_R8G8B8A8_UNORM,
};

/// Texture formats the spike exercises: the Qt `qt-texture-spike` consumer
/// imports BGRA8 and RGBA16F today, and RGBA8 is the `fromNative` test format.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    Bgra8,
    Rgba8,
    Rgba16F,
}

impl Format {
    pub fn wgpu(self) -> wgpu::TextureFormat {
        match self {
            Format::Bgra8 => wgpu::TextureFormat::Bgra8Unorm,
            Format::Rgba8 => wgpu::TextureFormat::Rgba8Unorm,
            Format::Rgba16F => wgpu::TextureFormat::Rgba16Float,
        }
    }

    pub fn dxgi(self) -> DXGI_FORMAT {
        match self {
            Format::Bgra8 => DXGI_FORMAT_B8G8R8A8_UNORM,
            Format::Rgba8 => DXGI_FORMAT_R8G8B8A8_UNORM,
            Format::Rgba16F => DXGI_FORMAT_R16G16B16A16_FLOAT,
        }
    }

    pub fn bytes_per_pixel(self) -> u32 {
        match self {
            Format::Bgra8 | Format::Rgba8 => 4,
            Format::Rgba16F => 8,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Format::Bgra8 => "BGRA8",
            Format::Rgba8 => "RGBA8",
            Format::Rgba16F => "RGBA16F",
        }
    }
}

/// How the wrapper tells wgpu about the texture's driver-side state.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InitialState {
    /// Let wgpu insert the first COMMON -> RENDER_TARGET barrier. This is the
    /// honest description of a freshly created COMMON resource.
    Uninitialized,
    /// Tell wgpu the resource is already a render target and emit no barrier.
    /// Useful to prove the implicit-promotion path works.
    ColorTarget,
}

impl InitialState {
    fn wgpu(self) -> wgpu::TextureUses {
        match self {
            InitialState::Uninitialized => wgpu::TextureUses::UNINITIALIZED,
            InitialState::ColorTarget => wgpu::TextureUses::COLOR_TARGET,
        }
    }
}

/// An app-owned shareable D3D12 texture wrapped as a wgpu render target.
///
/// `texture`, `resource`, `size` and `format` may not all be read by a given
/// consumer, but they are part of the published handle: dropping `texture` or
/// `resource` early invalidates the surface.
#[allow(dead_code)]
pub struct SharedCanvas {
    pub texture: wgpu::Texture,
    pub view: wgpu::TextureView,
    pub size: (u32, u32),
    pub format: Format,
    /// NT handle from `ID3D12Device::CreateSharedHandle`. Own this; duplicate it
    /// (`DuplicateHandle`) for each consumer that needs its own copy.
    pub handle: HANDLE,
    /// Adapter LUID of the device that created the resource. The consumer must
    /// pick the same adapter before `OpenSharedResource1`, otherwise it gets
    /// `E_INVALIDARG`/`DXGI_ERROR_UNSUPPORTED`.
    pub luid: LUID,
    /// Shared fence signalled by the producer after every submit.
    pub fence: ID3D12Fence,
    /// NT handle for `fence`.
    pub fence_handle: HANDLE,
    /// The raw resource. Keeping it alive is required: wgpu's wrapper has no
    /// allocation and does not own the resource.
    pub resource: ID3D12Resource,
}

impl SharedCanvas {
    /// Creates the D3D12 resource on the **same device** wgpu uses and wraps it.
    ///
    /// `simultaneous` controls `D3D12_HEAP_FLAG_ALLOW_SIMULTANEOUS_ACCESS`.
    /// Keep it on for the Qt path; the resource flag is always set because
    /// rendering to the shared texture needs the implicit promotion/decay.
    pub fn new(
        device: &wgpu::Device,
        size: (u32, u32),
        format: Format,
        simultaneous: bool,
        initial_state: InitialState,
    ) -> Result<Self> {
        let (width, height) = size;
        anyhow::ensure!(width > 0 && height > 0, "texture size must be non-zero");

        // The hal device is borrowed only while the resource and handles are
        // created. The resource is a reference-counted COM object, so dropping
        // the guard is fine.
        let (resource, handle, fence, fence_handle, luid) = {
            let hal = unsafe { device.as_hal::<wgpu::hal::api::Dx12>() }
                .context("wgpu device is not Direct3D 12")?;
            let raw = hal.raw_device();
            let luid = unsafe { raw.GetAdapterLuid() };

            let heap = D3D12_HEAP_PROPERTIES {
                Type: D3D12_HEAP_TYPE_DEFAULT,
                CPUPageProperty: D3D12_CPU_PAGE_PROPERTY_UNKNOWN,
                MemoryPoolPreference: D3D12_MEMORY_POOL_UNKNOWN,
                CreationNodeMask: 1,
                VisibleNodeMask: 1,
            };

            let heap_flags = D3D12_HEAP_FLAG_SHARED;
            let mut resource_flags = D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET;
            if simultaneous {
                resource_flags |= D3D12_RESOURCE_FLAG_ALLOW_SIMULTANEOUS_ACCESS;
            }

            let desc = D3D12_RESOURCE_DESC {
                Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
                Alignment: 0,
                Width: u64::from(width),
                Height: height,
                DepthOrArraySize: 1,
                MipLevels: 1,
                Format: format.dxgi(),
                SampleDesc: windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                Layout: D3D12_TEXTURE_LAYOUT_UNKNOWN,
                Flags: resource_flags,
            };

            let clear = D3D12_CLEAR_VALUE {
                Format: format.dxgi(),
                Anonymous: D3D12_CLEAR_VALUE_0 {
                    Color: [0.0, 0.0, 0.0, 1.0],
                },
            };

            let mut resource: Option<ID3D12Resource> = None;
            unsafe {
                raw.CreateCommittedResource(
                    &heap,
                    heap_flags,
                    &desc,
                    D3D12_RESOURCE_STATE_COMMON,
                    Some(&clear),
                    &mut resource,
                )
            }
            .context(
                "CreateCommittedResource(shared texture) failed; see the D3D12 debug layer message",
            )?;
            let resource = resource.context("CreateCommittedResource returned no resource")?;

            let child: ID3D12DeviceChild = resource.cast()?;
            let handle =
                unsafe { raw.CreateSharedHandle(&child, None, GENERIC_ALL.0, PCWSTR::null()) }
                    .context("CreateSharedHandle(texture)")?;

            let fence: ID3D12Fence =
                unsafe { raw.CreateFence(0, D3D12_FENCE_FLAG_SHARED) }.context("CreateFence")?;
            let fence_child: ID3D12DeviceChild = fence.cast()?;
            let fence_handle = unsafe {
                raw.CreateSharedHandle(&fence_child, None, GENERIC_ALL.0, PCWSTR::null())
            }
            .context("CreateSharedHandle(fence)")?;

            (resource, handle, fence, fence_handle, luid)
        };

        let wgpu_size = wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        };
        let desc = wgpu::TextureDescriptor {
            label: Some("shared canvas"),
            size: wgpu_size,
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: format.wgpu(),
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                | wgpu::TextureUsages::TEXTURE_BINDING
                | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        };

        // SAFETY: the resource was created on this device, has exactly the
        // format/size/mip/sample count in `desc`, and is in COMMON state. We
        // keep our own reference to it for as long as the wgpu texture lives.
        let hal_texture = unsafe {
            wgpu::hal::dx12::Device::texture_from_raw(
                resource.clone(),
                format.wgpu(),
                wgpu::TextureDimension::D2,
                wgpu_size,
                1,
                1,
            )
        };

        let scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
        let texture = unsafe {
            device.create_texture_from_hal::<wgpu::hal::api::Dx12>(
                hal_texture,
                &desc,
                initial_state.wgpu(),
            )
        };
        if let Some(err) = pollster::block_on(scope.pop()) {
            unsafe {
                let _ = CloseHandle(handle);
                let _ = CloseHandle(fence_handle);
            }
            bail!("wgpu rejected create_texture_from_hal: {err}");
        }

        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        Ok(Self {
            texture,
            view,
            size,
            format,
            handle,
            luid,
            fence,
            fence_handle,
            resource,
        })
    }

    /// Stage a signal of the shared producer fence for the **next**
    /// `queue.submit`. wgpu-hal enqueues it after the submitted command lists,
    /// so the D3D11 consumer that waits on `(fence, value)` sees finished
    /// pixels. Call this before submitting the frame.
    pub fn stage_signal(&self, queue: &wgpu::Queue, value: u64) -> Result<()> {
        let hal = unsafe { queue.as_hal::<wgpu::hal::api::Dx12>() }
            .context("wgpu queue is not Direct3D 12")?;
        hal.add_signal_fence(self.fence.clone(), value);
        Ok(())
    }

    /// Stage a wait on the shared fence for the **next** `queue.submit`, before
    /// its command lists. Call this before reusing a buffer the consumer has
    /// not released yet.
    pub fn stage_wait(&self, queue: &wgpu::Queue, value: u64) -> Result<()> {
        let hal = unsafe { queue.as_hal::<wgpu::hal::api::Dx12>() }
            .context("wgpu queue is not Direct3D 12")?;
        hal.add_wait_fence(self.fence.clone(), value);
        Ok(())
    }
}

impl Drop for SharedCanvas {
    fn drop(&mut self) {
        // wgpu's wrapper does not own the resource; our `resource` field does.
        // The raw queue may still be using the texture if the caller drops
        // without idling, so production code should poll the device first.
        unsafe {
            let _ = CloseHandle(self.handle);
            let _ = CloseHandle(self.fence_handle);
        }
    }
}
