//! Ferrous patch: shows a window through Direct3D 11, with everything in it still drawn on
//! Direct3D 12. See `FERROUS-PATCH.md` for why.
//!
//! egui draws into a texture both sides can open instead of into the window's back buffer. The
//! Direct3D 11 side copies it into its own swap chain and presents that. One fence orders the two on
//! the graphics card, so neither the window's thread nor the card ever waits for the other for long:
//! drawing signals an odd value, the copy waits for it and signals the next even one, and the next
//! drawing waits for that.

use windows::Win32::Foundation::{CloseHandle, GENERIC_ALL, HANDLE, HMODULE, HWND};
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_UNKNOWN;
use windows::Win32::Graphics::Direct3D11::{
    D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_SDK_VERSION, D3D11CreateDevice, ID3D11Device,
    ID3D11Device5, ID3D11DeviceContext, ID3D11DeviceContext4, ID3D11Fence, ID3D11Texture2D,
};
use windows::Win32::Graphics::Direct3D12::{
    D3D12_FENCE_FLAG_SHARED, D3D12_HEAP_FLAG_SHARED, D3D12_HEAP_PROPERTIES,
    D3D12_HEAP_TYPE_DEFAULT, D3D12_RESOURCE_DESC, D3D12_RESOURCE_DIMENSION_TEXTURE2D,
    D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET, D3D12_RESOURCE_FLAG_ALLOW_SIMULTANEOUS_ACCESS,
    D3D12_RESOURCE_STATE_COMMON, ID3D12Device, ID3D12DeviceChild, ID3D12Fence, ID3D12Resource,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_FORMAT, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_R8G8B8A8_UNORM, DXGI_FORMAT_UNKNOWN,
    DXGI_SAMPLE_DESC,
};
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, DXGI_MWA_NO_ALT_ENTER, DXGI_PRESENT, DXGI_SWAP_CHAIN_DESC1,
    DXGI_SWAP_CHAIN_FLAG, DXGI_SWAP_EFFECT_FLIP_DISCARD, DXGI_USAGE_RENDER_TARGET_OUTPUT,
    IDXGIAdapter, IDXGIDevice1, IDXGIFactory4, IDXGISwapChain1,
};
use windows::core::{Error, Interface as _, PCWSTR, Result};

type Dx12 = wgpu::hal::api::Dx12;

/// The back buffers of the swap chain.
const BUFFERS: u32 = 3;

fn unsupported(why: &str) -> Error {
    Error::new(windows::Win32::Foundation::E_NOTIMPL, why)
}

/// Closes a shared handle once both sides have opened it.
struct Shared(HANDLE);

impl Drop for Shared {
    fn drop(&mut self) {
        // SAFETY: made by `CreateSharedHandle`, owned here and closed once.
        unsafe {
            _ = CloseHandle(self.0);
        }
    }
}

fn share(device: &ID3D12Device, what: &ID3D12DeviceChild) -> Result<Shared> {
    // SAFETY: `what` was created on `device` as shareable.
    unsafe { device.CreateSharedHandle(what, None, GENERIC_ALL.0, PCWSTR::null()) }.map(Shared)
}

/// The picture both sides use, at the window's size.
struct Picture {
    drawn: wgpu::Texture,
    shown: ID3D11Texture2D,
    size: (u32, u32),
}

pub(super) struct Present11 {
    chain: IDXGISwapChain1,
    context: ID3D11DeviceContext4,
    device: ID3D11Device5,
    fence12: ID3D12Fence,
    fence11: ID3D11Fence,
    /// The last value either side was told to signal.
    value: u64,
    format: (wgpu::TextureFormat, DXGI_FORMAT),
    picture: Picture,
}

impl Present11 {
    /// Fails, and changes nothing about the window, when this window can't be shown this way. The
    /// window must have no other swap chain.
    pub(super) fn new(
        device: &wgpu::Device,
        format: wgpu::TextureFormat,
        window: isize,
        size: (u32, u32),
        latency: u32,
    ) -> Result<Self> {
        let dxgi = match format {
            wgpu::TextureFormat::Bgra8Unorm => DXGI_FORMAT_B8G8R8A8_UNORM,
            wgpu::TextureFormat::Rgba8Unorm => DXGI_FORMAT_R8G8B8A8_UNORM,
            _ => return Err(unsupported("the window's pixel format")),
        };
        let device12 = raw_device(device)?;
        // SAFETY: plain creation calls; everything passed in outlives them.
        unsafe {
            let factory: IDXGIFactory4 = CreateDXGIFactory1()?;
            // The same card as the drawing, or it could not open the picture.
            let adapter: IDXGIAdapter = factory.EnumAdapterByLuid(device12.GetAdapterLuid())?;
            let (mut device11, mut context) = (None, None);
            D3D11CreateDevice(
                &adapter,
                D3D_DRIVER_TYPE_UNKNOWN,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                None,
                D3D11_SDK_VERSION,
                Some(&mut device11),
                None,
                Some(&mut context),
            )?;
            let none = || unsupported("no Direct3D 11 device");
            let device11: ID3D11Device = device11.ok_or_else(none)?;
            let context: ID3D11DeviceContext = context.ok_or_else(none)?;
            let device11: ID3D11Device5 = device11.cast()?;
            let context: ID3D11DeviceContext4 = context.cast()?;
            _ = device11
                .cast::<IDXGIDevice1>()?
                .SetMaximumFrameLatency(latency.clamp(1, 16));

            let fence12: ID3D12Fence = device12.CreateFence(0, D3D12_FENCE_FLAG_SHARED)?;
            let handle = share(&device12, &fence12.cast()?)?;
            let mut fence11: Option<ID3D11Fence> = None;
            device11.OpenSharedFence(handle.0, &mut fence11)?;
            let fence11 = fence11.ok_or_else(|| unsupported("no shared fence"))?;

            let format = (format, dxgi);
            let picture = Picture::new(device, &device12, &device11, format, size)?;
            // Last: from here on the window belongs to this swap chain.
            let window = HWND(window as *mut _);
            let chain = factory.CreateSwapChainForHwnd(
                &device11,
                window,
                &DXGI_SWAP_CHAIN_DESC1 {
                    Width: size.0,
                    Height: size.1,
                    Format: dxgi,
                    SampleDesc: DXGI_SAMPLE_DESC {
                        Count: 1,
                        Quality: 0,
                    },
                    BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
                    BufferCount: BUFFERS,
                    SwapEffect: DXGI_SWAP_EFFECT_FLIP_DISCARD,
                    ..Default::default()
                },
                None,
                None,
            )?;
            _ = factory.MakeWindowAssociation(window, DXGI_MWA_NO_ALT_ENTER);
            Ok(Self {
                chain,
                context,
                device: device11,
                fence12,
                fence11,
                value: 0,
                format,
                picture,
            })
        }
    }

    pub(super) fn resize(&mut self, device: &wgpu::Device, size: (u32, u32)) -> Result<()> {
        if self.picture.size == size {
            return Ok(());
        }
        let picture = Picture::new(device, &raw_device(device)?, &self.device, self.format, size)?;
        self.let_go();
        // SAFETY: nothing holds a back buffer: `show` drops its own, and `let_go` just released the
        // context's.
        unsafe {
            self.chain.ResizeBuffers(
                BUFFERS,
                size.0,
                size.1,
                DXGI_FORMAT_UNKNOWN,
                DXGI_SWAP_CHAIN_FLAG(0),
            )?;
        }
        self.picture = picture;
        Ok(())
    }

    /// Where to draw the next frame.
    pub(super) fn target(&self) -> &wgpu::Texture {
        &self.picture.drawn
    }

    /// Orders the next submission to `queue`, which must be the one that draws into
    /// [`Self::target`], after the last copy and before the next.
    pub(super) fn before_submit(&mut self, queue: &wgpu::Queue) -> Result<()> {
        // SAFETY: only used to stage fence operations, and dropped before anything is submitted.
        let hal = unsafe { queue.as_hal::<Dx12>() }.ok_or_else(|| unsupported("the queue"))?;
        if self.value > 0 {
            hal.add_wait_fence(self.fence12.clone(), self.value);
        }
        self.value += 1;
        hal.add_signal_fence(self.fence12.clone(), self.value);
        Ok(())
    }

    /// Shows what was just submitted.
    pub(super) fn show(&mut self) -> Result<()> {
        let drawn = self.value;
        self.value += 1;
        // SAFETY: both textures have the swap chain's size and format, and the context is only used
        // on the painter's thread.
        unsafe {
            let copied = self.chain.GetBuffer::<ID3D11Texture2D>(0).and_then(|back| {
                self.context.Wait(&self.fence11, drawn)?;
                self.context.CopyResource(&back, &self.picture.shown);
                Ok(())
            });
            // Even when it could not be copied: the next drawing waits for this.
            self.context.Signal(&self.fence11, self.value)?;
            if let Err(err) = copied {
                self.context.Flush();
                return Err(err);
            }
            self.chain.Present(1, DXGI_PRESENT(0)).ok()
        }
    }

    /// Releases the back buffers. Direct3D 11 puts that off otherwise, and a window can't get another
    /// swap chain until it has happened.
    fn let_go(&self) {
        // SAFETY: only used on the painter's thread.
        unsafe {
            self.context.ClearState();
            self.context.Flush();
        }
    }
}

impl Drop for Present11 {
    fn drop(&mut self) {
        self.let_go();
    }
}

impl Picture {
    fn new(
        device: &wgpu::Device,
        device12: &ID3D12Device,
        device11: &ID3D11Device5,
        (format, dxgi): (wgpu::TextureFormat, DXGI_FORMAT),
        size: (u32, u32),
    ) -> Result<Self> {
        let mut resource: Option<ID3D12Resource> = None;
        // SAFETY: plain creation calls on `device12`, with descriptions that live through them.
        let (resource, shown) = unsafe {
            device12.CreateCommittedResource(
                &D3D12_HEAP_PROPERTIES {
                    Type: D3D12_HEAP_TYPE_DEFAULT,
                    ..Default::default()
                },
                D3D12_HEAP_FLAG_SHARED,
                &D3D12_RESOURCE_DESC {
                    Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
                    Width: u64::from(size.0),
                    Height: size.1,
                    DepthOrArraySize: 1,
                    MipLevels: 1,
                    Format: dxgi,
                    SampleDesc: DXGI_SAMPLE_DESC {
                        Count: 1,
                        Quality: 0,
                    },
                    // Simultaneous access: it is back in the common state after every submission,
                    // which is what the other side needs.
                    Flags: D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET
                        | D3D12_RESOURCE_FLAG_ALLOW_SIMULTANEOUS_ACCESS,
                    ..Default::default()
                },
                D3D12_RESOURCE_STATE_COMMON,
                None,
                &mut resource,
            )?;
            let resource = resource.ok_or_else(|| unsupported("no shared picture"))?;
            let handle = share(device12, &resource.cast()?)?;
            let shown: ID3D11Texture2D = device11.OpenSharedResource1(handle.0)?;
            (resource, shown)
        };
        let extent = wgpu::Extent3d {
            width: size.0,
            height: size.1,
            depth_or_array_layers: 1,
        };
        // SAFETY: created just above on this device, with exactly this size and format and in the
        // common state. Every frame clears it before drawing.
        let drawn = unsafe {
            device.create_texture_from_hal::<Dx12>(
                wgpu::hal::dx12::Device::texture_from_raw(
                    resource,
                    format,
                    wgpu::TextureDimension::D2,
                    extent,
                    1,
                    1,
                ),
                &wgpu::TextureDescriptor {
                    label: Some("egui_shown_through_d3d11"),
                    size: extent,
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format,
                    usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
                    view_formats: &[],
                },
                wgpu::TextureUses::UNINITIALIZED,
            )
        };
        Ok(Self { drawn, shown, size })
    }
}

fn raw_device(device: &wgpu::Device) -> Result<ID3D12Device> {
    // SAFETY: only used to take another reference to the raw device.
    let hal = unsafe { device.as_hal::<Dx12>() };
    let hal = hal.ok_or_else(|| unsupported("the window is not drawn with Direct3D 12"))?;
    Ok(hal.raw_device().clone())
}
