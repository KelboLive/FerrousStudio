//! A tiny present after each piece of an encoder's Direct3D 11 work.
//!
//! With hardware GPU scheduling on, Windows counts a program as busy after its work is done, until
//! it presents. `ferrous_render::settle` presents after the compositor's and the window's work, but
//! a frame's conversion and its hand-over to NVENC come after that, on devices of their own, and
//! while recording the count climbed to 40 % and more again. So those devices end with a present
//! too: 16 x 16 pixels, attached to nothing, never waited for.
//!
//! `FERROUS_GPU_SETTLE=0` turns all of it off, `frame` leaves only the compositor's and the window's,
//! and `convert` adds the conversion's but not the hand-over's: for telling them apart.

use windows::core::{Interface as _, Result};
use windows::Win32::Foundation::E_FAIL;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;

/// How much of it is on, each including the ones before.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Settle {
    Off,
    Frame,
    Convert,
    All,
}

pub fn settle() -> Settle {
    static MODE: std::sync::OnceLock<Settle> = std::sync::OnceLock::new();
    *MODE.get_or_init(|| parse(std::env::var("FERROUS_GPU_SETTLE").ok().as_deref()))
}

fn parse(value: Option<&str>) -> Settle {
    match value.unwrap_or("").trim().to_ascii_lowercase().as_str() {
        "0" | "off" | "false" => Settle::Off,
        "frame" => Settle::Frame,
        "convert" => Settle::Convert,
        _ => Settle::All,
    }
}

/// The swap chain of one device. Used on the thread that uses the device's context.
pub(crate) struct Tail {
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    chain: IDXGISwapChain1,
}

impl Tail {
    /// `None` when `from` is not on, or this device can't: the number is wrong then, nothing else.
    pub(crate) fn new(
        device: &ID3D11Device,
        context: &ID3D11DeviceContext,
        from: Settle,
    ) -> Option<Self> {
        if settle() < from {
            return None;
        }
        Self::make(device, context)
            .inspect_err(|e| log::warn!("GPU settle: not for this encoder device: {e}"))
            .ok()
    }

    fn make(device: &ID3D11Device, context: &ID3D11DeviceContext) -> Result<Self> {
        // SAFETY: plain creation calls on a live device.
        unsafe {
            let adapter = device.cast::<IDXGIDevice>()?.GetAdapter()?;
            let factory: IDXGIFactory2 = adapter.GetParent()?;
            let chain = factory.CreateSwapChainForComposition(
                device,
                &DXGI_SWAP_CHAIN_DESC1 {
                    Width: 16,
                    Height: 16,
                    Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    SampleDesc: DXGI_SAMPLE_DESC {
                        Count: 1,
                        Quality: 0,
                    },
                    BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
                    BufferCount: 2,
                    SwapEffect: DXGI_SWAP_EFFECT_FLIP_DISCARD,
                    ..Default::default()
                },
                None,
            )?;
            Ok(Self {
                device: device.clone(),
                context: context.clone(),
                chain,
            })
        }
    }

    /// Presents after what the context was given so far. False when it can't any more.
    fn show(&self) -> bool {
        self.present()
            .inspect_err(|e| log::warn!("GPU settle: stopped for this encoder device: {e}"))
            .is_ok()
    }

    fn present(&self) -> Result<()> {
        // SAFETY: the caller is on the context's thread, and the view lives through the call.
        unsafe {
            let back: ID3D11Texture2D = self.chain.GetBuffer(0)?;
            let mut view = None;
            self.device
                .CreateRenderTargetView(&back, None, Some(&mut view))?;
            let view: ID3D11RenderTargetView = view.ok_or(E_FAIL)?;
            self.context.ClearRenderTargetView(&view, &[0.0; 4]);
            match self.chain.Present(0, DXGI_PRESENT_DO_NOT_WAIT) {
                // The ones before are still on their way; they will do.
                DXGI_ERROR_WAS_STILL_DRAWING => {
                    self.context.Flush();
                    Ok(())
                }
                shown => shown.ok(),
            }
        }
    }
}

/// Presents, and gives up for good the first time that fails.
pub(crate) fn show(tail: &mut Option<Tail>) {
    if tail.as_ref().is_some_and(|t| !t.show()) {
        *tail = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_is_on_unless_told_otherwise() {
        assert_eq!(parse(None), Settle::All);
        assert_eq!(parse(Some("1")), Settle::All);
        assert_eq!(parse(Some(" OFF ")), Settle::Off);
        assert_eq!(parse(Some("0")), Settle::Off);
        assert_eq!(parse(Some("frame")), Settle::Frame);
        assert!(Settle::Off < Settle::Frame && Settle::Convert < Settle::All);
    }

    /// On Windows' software card: every present goes through and none of them waits.
    #[test]
    fn presenting_works_and_does_not_wait() {
        unsafe {
            let factory: IDXGIFactory4 = CreateDXGIFactory1().unwrap();
            let adapter: IDXGIAdapter = factory.EnumWarpAdapter().unwrap();
            let (mut device, mut context) = (None, None);
            D3D11CreateDevice(
                &adapter,
                windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_UNKNOWN,
                Default::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                None,
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                Some(&mut context),
            )
            .unwrap();
            let tail = Tail::make(&device.unwrap(), &context.unwrap()).unwrap();
            let start = std::time::Instant::now();
            for _ in 0..300 {
                tail.present().unwrap();
            }
            // Waiting for a 60 Hz screen would take five seconds.
            assert!(start.elapsed().as_secs() < 4, "{:?}", start.elapsed());
        }
    }
}
