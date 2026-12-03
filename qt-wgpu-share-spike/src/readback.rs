//! Second D3D11 device: open the NT handle the D3D12 device exported, copy to a
//! staging texture, map, and hand the raw pixels back.

use anyhow::{Context, Result};
use windows::core::Interface;
use windows::Win32::Foundation::{HANDLE, LUID};
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_UNKNOWN;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC;
use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, IDXGIFactory4};

use crate::shared::Format;

pub struct Frame {
    pub width: u32,
    pub height: u32,
    pub format: Format,
    /// Rows are tightly copied out of the mapped staging texture; the pitch is
    /// removed. Still in the texture's native channel order.
    pub data: Vec<u8>,
    pub row_pitch: u32,
}

impl Frame {
    pub fn pixel(&self, x: u32, y: u32) -> &[u8] {
        let bpp = self.format.bytes_per_pixel() as usize;
        let off = (y * self.width + x) as usize * bpp;
        &self.data[off..off + bpp]
    }
}

pub struct Readback {
    /// Kept alive for the lifetime of `context` and `shared`.
    _device: ID3D11Device,
    context: ID3D11DeviceContext,
    context4: ID3D11DeviceContext4,
    shared: ID3D11Texture2D,
    staging: ID3D11Texture2D,
    fence: ID3D11Fence,
    width: u32,
    height: u32,
    format: Format,
}

impl Readback {
    pub fn new(luid: LUID, handle: HANDLE, fence_handle: HANDLE, format: Format) -> Result<Self> {
        // Same adapter as the D3D12 device, or OpenSharedResource1 fails.
        let factory: IDXGIFactory4 =
            unsafe { CreateDXGIFactory1() }.context("CreateDXGIFactory1")?;
        let adapter: windows::Win32::Graphics::Dxgi::IDXGIAdapter =
            unsafe { factory.EnumAdapterByLuid(luid) }
                .context("EnumAdapterByLuid (does the D3D11 adapter match the wgpu adapter?)")?;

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
        }
        .context("D3D11CreateDevice")?;
        let device = device.context("D3D11CreateDevice returned no device")?;
        let context = context.context("D3D11CreateDevice returned no context")?;

        let device1: ID3D11Device1 = device.cast().context("ID3D11Device1")?;
        let shared: ID3D11Texture2D = unsafe { device1.OpenSharedResource1(handle) }
            .context("OpenSharedResource1(shared texture)")?;

        let device5: ID3D11Device5 = device.cast().context("ID3D11Device5")?;
        let context4: ID3D11DeviceContext4 = context.cast().context("ID3D11DeviceContext4")?;
        let mut fence: Option<ID3D11Fence> = None;
        unsafe { device5.OpenSharedFence(fence_handle, &mut fence) }.context("OpenSharedFence")?;
        let fence = fence.context("OpenSharedFence returned no fence")?;

        let mut desc = D3D11_TEXTURE2D_DESC::default();
        unsafe { shared.GetDesc(&mut desc) };
        anyhow::ensure!(
            desc.Format == format.dxgi(),
            "opened shared texture has {:?}, expected {:?}",
            desc.Format,
            format.dxgi()
        );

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
            // D3D11_CPU_ACCESS_READ
            CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
            MiscFlags: 0,
        };
        let mut staging: Option<ID3D11Texture2D> = None;
        unsafe { device.CreateTexture2D(&staging_desc, None, Some(&mut staging)) }
            .context("CreateTexture2D(staging)")?;
        let staging = staging.context("CreateTexture2D returned no texture")?;

        Ok(Self {
            _device: device,
            context,
            context4,
            shared,
            staging,
            fence,
            width: desc.Width,
            height: desc.Height,
            format,
        })
    }

    pub fn size(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    /// Queue a GPU wait on the producer fence, copy the shared texture to the
    /// staging texture, then map. `Map` blocks until the copy (and therefore the
    /// producer's render) has completed.
    pub fn wait_and_read(&self, value: u64) -> Result<Frame> {
        unsafe {
            self.context4
                .Wait(&self.fence, value)
                .context("ID3D11DeviceContext4::Wait")?;
            self.context.CopyResource(&self.staging, &self.shared);
            let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
            self.context
                .Map(&self.staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))
                .context("ID3D11DeviceContext::Map(staging)")?;

            let row_pitch = mapped.RowPitch;
            let len = row_pitch as usize * self.height as usize;
            let mut data = vec![0u8; len];
            std::ptr::copy_nonoverlapping(mapped.pData as *const u8, data.as_mut_ptr(), len);
            self.context.Unmap(&self.staging, 0);

            Ok(Frame {
                width: self.width,
                height: self.height,
                format: self.format,
                data,
                row_pitch,
            })
        }
    }

    /// Tell the D3D12 producer this buffer is free again. Queue it after the
    /// copy so the producer's next write cannot race the read.
    pub fn release(&self, value: u64) -> Result<()> {
        unsafe { self.context4.Signal(&self.fence, value) }
            .context("ID3D11DeviceContext4::Signal")?;
        // D3D11 command buffers are submitted lazily. Without this Flush the
        // signal can sit in the context while the D3D12 producer waits on it,
        // stalling the next frame by several milliseconds.
        unsafe { self.context.Flush() };
        Ok(())
    }
}
