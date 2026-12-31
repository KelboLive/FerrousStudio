//! What this PC has: its graphics cards, and the encoders Windows offers for each.

use windows::core::PWSTR;
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::CoTaskMemFree;

use crate::{Codec, Error, Result};

/// A DXGI adapter, as `IDXGIFactory1::EnumAdapters1` reports it.
#[derive(Clone, Debug)]
pub struct Adapter {
    pub name: String,
    pub luid: i64,
    pub vendor_id: u32,
    pub device_id: u32,
    pub dedicated_video_memory: usize,
    /// `DXGI_ADAPTER_FLAG_SOFTWARE` (e.g. the WARP adapter): never the pick for a hardware MFT.
    pub software: bool,
}

impl Adapter {
    /// NVIDIA's PCI vendor ID (0x10DE): the adapter this crate exists to get *off*.
    pub const VENDOR_NVIDIA: u32 = 0x10DE;

    /// Whether this adapter is NVIDIA (vendor 0x10DE).
    pub fn is_nvidia(&self) -> bool {
        self.vendor_id == Self::VENDOR_NVIDIA
    }
}

/// A hardware encoder MFT, as `MFTEnumEx` reports it.
#[derive(Clone, Debug)]
pub struct EncoderMft {
    pub codec: Codec,
    pub friendly_name: String,
    pub clsid: windows::core::GUID,
    /// `MF_SA_D3D11_AWARE`: accepts D3D11 (DXGI) surfaces directly, no CPU read-back needed.
    pub d3d11_aware: bool,
}

/// Everything [`probe`] found.
#[derive(Clone, Debug, Default)]
pub struct Report {
    pub adapters: Vec<Adapter>,
    pub encoders: Vec<EncoderMft>,
}

impl std::fmt::Display for Report {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        writeln!(f, "DXGI adapters:")?;
        for a in &self.adapters {
            writeln!(
                f,
                "  {} (LUID {}, VID {:#06x}, DID {:#06x}, {} MB dedicated{})",
                a.name,
                a.luid,
                a.vendor_id,
                a.device_id,
                a.dedicated_video_memory / (1024 * 1024),
                if a.software { ", software" } else { "" }
            )?;
        }
        writeln!(f, "Hardware encoder MFTs:")?;
        if self.encoders.is_empty() {
            writeln!(f, "  (none found)")?;
        }
        for e in &self.encoders {
            writeln!(
                f,
                "  {:?}: {} (CLSID {:?}, D3D11-aware: {})",
                e.codec, e.friendly_name, e.clsid, e.d3d11_aware
            )?;
        }
        Ok(())
    }
}

impl Report {
    /// The first card that is not NVIDIA's: that one has `ferrous-nvenc`.
    pub fn preferred_adapter(&self) -> Option<&Adapter> {
        self.adapters.iter().find(|a| !a.software && !a.is_nvidia())
    }
}

/// Looks for both.
pub fn probe() -> Result<Report> {
    let adapters = list_adapters()?;
    let mut encoders = Vec::new();
    for codec in [Codec::H264, Codec::Hevc] {
        match list_hardware_encoders(codec) {
            Ok(mut found) => encoders.append(&mut found),
            Err(e) => log::warn!("{codec:?} hardware encoder enumeration failed: {e}"),
        }
    }
    Ok(Report { adapters, encoders })
}

/// Every graphics card Windows knows, built in or not.
pub fn list_adapters() -> Result<Vec<Adapter>> {
    use windows::Win32::Graphics::Dxgi::{
        CreateDXGIFactory1, IDXGIFactory1, DXGI_ADAPTER_FLAG_SOFTWARE,
    };

    // SAFETY: CreateDXGIFactory1 has no preconditions beyond COM being initialised, which the
    // `windows` crate's apartment-free call wrapper handles for a plain factory creation.
    let factory: IDXGIFactory1 =
        unsafe { CreateDXGIFactory1() }.map_err(|e| Error::windows("CreateDXGIFactory1", e))?;

    let mut out = Vec::new();
    for i in 0.. {
        // SAFETY: `factory` is a live IDXGIFactory1; EnumAdapters1 returns DXGI_ERROR_NOT_FOUND
        // (mapped to an Err by windows-rs) once `i` exceeds the adapter count, which ends the loop.
        let adapter = match unsafe { factory.EnumAdapters1(i) } {
            Ok(a) => a,
            Err(_) => break,
        };
        // SAFETY: `adapter` is a live IDXGIAdapter1; GetDesc1 fills a plain-data out-param.
        let desc = unsafe { adapter.GetDesc1() }.map_err(|e| Error::windows("GetDesc1", e))?;
        let name = String::from_utf16_lossy(
            &desc.Description[..desc
                .Description
                .iter()
                .position(|&c| c == 0)
                .unwrap_or(desc.Description.len())],
        );
        out.push(Adapter {
            name,
            luid: (desc.AdapterLuid.HighPart as i64) << 32 | desc.AdapterLuid.LowPart as i64,
            vendor_id: desc.VendorId,
            device_id: desc.DeviceId,
            dedicated_video_memory: desc.DedicatedVideoMemory,
            software: (desc.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32) != 0,
        });
    }
    Ok(out)
}

/// Every graphics card's encoders for `codec`.
pub fn list_hardware_encoders(codec: Codec) -> Result<Vec<EncoderMft>> {
    let _runtime = crate::interop::Runtime::start()?;
    let output = MFT_REGISTER_TYPE_INFO {
        guidMajorType: MFMediaType_Video,
        guidSubtype: match codec {
            Codec::H264 => MFVideoFormat_H264,
            Codec::Hevc => MFVideoFormat_HEVC,
        },
    };
    let mut list: *mut Option<IMFActivate> = std::ptr::null_mut();
    let mut count = 0u32;
    // SAFETY: the out pointers are valid; the list is taken over by `take_activates`.
    let found = unsafe {
        MFTEnumEx(
            MFT_CATEGORY_VIDEO_ENCODER,
            MFT_ENUM_FLAG_HARDWARE | MFT_ENUM_FLAG_SORTANDFILTER,
            None,
            Some(&output),
            &mut list,
            &mut count,
        )
        .map_err(|e| Error::windows("MFTEnumEx", e))?;
        take_activates(list, count)
    };
    Ok(found
        .iter()
        .map(|a| EncoderMft {
            codec,
            friendly_name: friendly_name(a),
            // SAFETY: attribute getters on a live object.
            clsid: unsafe { a.GetGUID(&MFT_TRANSFORM_CLSID_Attribute) }.unwrap_or_default(),
            d3d11_aware: unsafe { a.GetUINT32(&MF_SA_D3D11_AWARE) }.unwrap_or(0) != 0,
        })
        .collect())
}

/// Takes over a list from `MFTEnumEx` or `MFTEnum2`: every entry is released when it is dropped, and
/// the list itself is freed here.
///
/// # Safety
/// `list` and `count` have to be what one of those calls gave back, and not used again.
pub(crate) unsafe fn take_activates(
    list: *mut Option<IMFActivate>,
    count: u32,
) -> Vec<IMFActivate> {
    if list.is_null() {
        return Vec::new();
    }
    // SAFETY: the call filled `count` entries; each is read out once.
    let all = (0..count as usize)
        .filter_map(|i| unsafe { list.add(i).read() })
        .collect();
    // SAFETY: the list was allocated for the caller to free.
    unsafe { CoTaskMemFree(Some(list.cast_const().cast())) };
    all
}

pub(crate) fn friendly_name(activate: &IMFActivate) -> String {
    let (mut text, mut len) = (PWSTR::null(), 0u32);
    // SAFETY: on success `text` is a string of ours to free, once.
    unsafe {
        let key = &MFT_FRIENDLY_NAME_Attribute;
        if activate
            .GetAllocatedString(key, &mut text, &mut len)
            .is_err()
            || text.is_null()
        {
            return "an encoder without a name".into();
        }
        let name = text.to_string().unwrap_or_default();
        CoTaskMemFree(Some(text.0.cast_const().cast()));
        name
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preferred_adapter_skips_software_and_nvidia() {
        let report = Report {
            adapters: vec![
                Adapter {
                    name: "Microsoft Basic Render Driver".into(),
                    luid: 1,
                    vendor_id: 0x1414,
                    device_id: 0x8c,
                    dedicated_video_memory: 0,
                    software: true,
                },
                Adapter {
                    name: "NVIDIA GeForce RTX 4070 Ti SUPER".into(),
                    luid: 2,
                    vendor_id: Adapter::VENDOR_NVIDIA,
                    device_id: 0x2705,
                    dedicated_video_memory: 16 * 1024 * 1024 * 1024,
                    software: false,
                },
                Adapter {
                    name: "AMD Radeon Graphics".into(),
                    luid: 3,
                    vendor_id: 0x1002,
                    device_id: 0x1681,
                    dedicated_video_memory: 512 * 1024 * 1024,
                    software: false,
                },
            ],
            encoders: vec![],
        };
        let picked = report.preferred_adapter().expect("an AMD iGPU is present");
        assert_eq!(picked.luid, 3);
    }

    #[test]
    fn preferred_adapter_is_none_when_only_nvidia_or_software_present() {
        let report = Report {
            adapters: vec![Adapter {
                name: "NVIDIA GeForce RTX 4070 Ti SUPER".into(),
                luid: 2,
                vendor_id: Adapter::VENDOR_NVIDIA,
                device_id: 0x2705,
                dedicated_video_memory: 0,
                software: false,
            }],
            encoders: vec![],
        };
        assert!(report.preferred_adapter().is_none());
    }

    /// Hardware test: run with `cargo test -p ferrous-mf-encode -- --ignored --nocapture` on the
    /// target rig. Prints the adapters and hardware encoder MFTs this machine actually has; record
    /// the output in `docs/archive/wip/mf-encode/REPORT.md` (PLAN.md step 1).
    #[test]
    #[ignore = "needs real DXGI/Media Foundation on the host; run explicitly"]
    fn prints_what_this_machine_has() {
        let report = probe().expect("probe should not error on a Windows box with a GPU driver");
        println!("{report}");
        assert!(!report.adapters.is_empty(), "no DXGI adapters found at all");
    }
}
