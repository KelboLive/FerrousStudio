//! "Let Ferrous Studio go first on the graphics card", for the Direct3D 11 devices.
//!
//! Raising the process is not enough: a game in front kept a Link at 16 pictures a second with only
//! that. OBS raises its device as well, and so does this, for every device that captures, converts,
//! encodes or decodes. Each of them passes through [`crate::settle::Source::context`].

use std::sync::atomic::{AtomicBool, Ordering};

use windows::core::Interface as _;
use windows::Win32::Graphics::Direct3D11::ID3D11Device;
use windows::Win32::Graphics::Dxgi::IDXGIDevice;

static FIRST: AtomicBool = AtomicBool::new(false);

/// The highest `SetGPUThreadPriority` takes.
const HIGHEST: i32 = 7;

/// Devices made from now on go first. The ones already there keep what they have.
pub fn go_first() {
    FIRST.store(true, Ordering::Relaxed);
}

pub(crate) fn apply(device: &ID3D11Device) {
    if !FIRST.load(Ordering::Relaxed) {
        return;
    }
    // SAFETY: a plain call on a live device.
    let raised = device
        .cast::<IDXGIDevice>()
        .and_then(|d| unsafe { d.SetGPUThreadPriority(HIGHEST) });
    if let Err(e) = raised {
        log::debug!("GPU priority: not for this device: {e}");
    }
}
