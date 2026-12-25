//! Enumeration: what hardware encoder MFTs and GPU adapters exist on this machine.
//!
//! This module is the one part of the crate implemented against the real Windows APIs rather than
//! stubbed, because enumeration is read-only and well-documented, unlike the encode path (see
//! `crate::interop`). Still unverified by a compile: see `docs/archive/wip/mf-encode/PLAN.md` item 1.
//!
//! Two separate lists, deliberately not merged:
//!
//! * [`list_adapters`] — every DXGI adapter (discrete + integrated), by `EnumAdapters1`. This is
//!   where "pick the iGPU / the non-NVIDIA one" adapter choice happens.
//! * [`list_hardware_encoders`] — every hardware H.264/HEVC encoder MFT, by `MFTEnumEx` with
//!   `MFT_ENUM_FLAG_HARDWARE`. A hardware encoder MFT is not itself scoped to one adapter: it binds
//!   to whichever D3D11 device you hand it later via `IMFTransform::ProcessMessage
//!   (MFT_MESSAGE_SET_D3D_MANAGER, ...)` (see `MF_SA_D3D11_AWARE`). So this probe cannot yet say
//!   "this MFT runs on adapter X" — only "a D3D11-aware hardware encoder MFT named ... exists". The
//!   adapter is proven by opening the MFT against a specific device and reading back the frames it
//!   actually encodes, which is PLAN.md step 3, not this probe.
//!
//! Expected windows-rs constants (0.62, `Win32_Media_MediaFoundation`), not invented: `MFStartup`,
//! `MFSTARTUP_FULL`, `MFShutdown`, `MFTEnumEx`, `MFT_CATEGORY_VIDEO_ENCODER`,
//! `MFT_ENUM_FLAG_HARDWARE`, `MFT_ENUM_FLAG_SORTANDFILTER`, `MFT_REGISTER_TYPE_INFO`,
//! `MFMediaType_Video`, `MFVideoFormat_H264`, `MFVideoFormat_HEVC`, `MFT_FRIENDLY_NAME_Attribute`,
//! `MF_SA_D3D11_AWARE`, `MFT_ENUM_HARDWARE_URL_Attribute`, `MFT_TRANSFORM_CLSID_Attribute`,
//! `IMFActivate`. TODO(verify): confirm the exact `MFTEnumEx` signature windows-rs generates for
//! this release — it is a plain `MFPLAT.dll` export with a `CoTaskMemAlloc`'d out-array
//! (`ppMFTActivate: *mut *mut Option<IMFActivate>`, `pnumMFTActivate: *mut u32`), not a COM
//! interface method, so windows-rs does not wrap it into a `Vec` the way it does for interface
//! methods; the call below assumes that shape and must be checked against
//! `cargo doc -p windows --open` (or docs.rs for the pinned version) before it is trusted.
//! Docs: <https://learn.microsoft.com/en-us/windows/win32/api/mfapi/nf-mfapi-mftenumex>.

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

/// Everything [`probe`] found: the adapters to choose from and the hardware encoders available,
/// plus which this probe recommends and why. Printed by `cargo test -p ferrous-mf-encode --
/// --ignored --nocapture` (`probe::tests::prints_what_this_machine_has`).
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
    /// The adapter this crate would prefer: not software, not NVIDIA (req #26: "prefer a
    /// non-NVIDIA hardware MFT"). Returns `None`, not a guess, when every adapter is NVIDIA or
    /// software — the caller (PLAN.md step 2) must then report "no hardware MFT, falling back"
    /// rather than silently picking NVENC's own adapter.
    pub fn preferred_adapter(&self) -> Option<&Adapter> {
        self.adapters.iter().find(|a| !a.software && !a.is_nvidia())
    }
}

/// Runs both enumerations. Requires `MFStartup`/`MFShutdown` to bracket it (done internally).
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

/// Lists every DXGI adapter (`IDXGIFactory1::EnumAdapters1`), discrete and integrated.
///
/// TODO(verify): `CreateDXGIFactory1` and `EnumAdapters1` are stable, long-documented APIs and the
/// struct fields below match `DXGI_ADAPTER_DESC1` field-for-field, but this has not been compiled
/// against the workspace's pinned `windows = "0.62"`. Docs:
/// <https://learn.microsoft.com/en-us/windows/win32/api/dxgi/nf-dxgi-createdxgifactory1>.
#[cfg(windows)]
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

#[cfg(not(windows))]
pub fn list_adapters() -> Result<Vec<Adapter>> {
    Err(Error::Unsupported(
        "DXGI adapter enumeration needs Windows".into(),
    ))
}

/// Lists hardware video-encoder MFTs for `codec` via `MFTEnumEx(MFT_CATEGORY_VIDEO_ENCODER,
/// MFT_ENUM_FLAG_HARDWARE | MFT_ENUM_FLAG_SORTANDFILTER, None, Some(&output_type))`.
///
/// TODO(verify): the out-array ownership. `MFTEnumEx` CoTaskMemAllocs the `IMFActivate` pointer
/// array; it must be freed with `CoTaskMemFree` after the friendly names are read out, which this
/// function does, but the exact windows-rs call shape (raw pointers vs. a wrapped slice) needs
/// checking against the pinned version before this is trusted. Docs:
/// <https://learn.microsoft.com/en-us/windows/win32/medfound/mft-enumeration>.
#[cfg(windows)]
pub fn list_hardware_encoders(codec: Codec) -> Result<Vec<EncoderMft>> {
    use windows::Win32::Media::MediaFoundation::{
        IMFActivate, MFMediaType_Video, MFShutdown, MFStartup, MFTEnumEx,
        MFT_FRIENDLY_NAME_Attribute, MFVideoFormat_H264, MFVideoFormat_HEVC, MFSTARTUP_FULL,
        MFT_CATEGORY_VIDEO_ENCODER, MFT_ENUM_FLAG, MFT_ENUM_FLAG_HARDWARE,
        MFT_ENUM_FLAG_SORTANDFILTER, MFT_REGISTER_TYPE_INFO, MF_SA_D3D11_AWARE,
    };
    use windows::Win32::System::Com::CoTaskMemFree;

    let subtype = match codec {
        Codec::H264 => MFVideoFormat_H264,
        Codec::Hevc => MFVideoFormat_HEVC,
    };
    let output_type = MFT_REGISTER_TYPE_INFO {
        guidMajorType: MFMediaType_Video,
        guidSubtype: subtype,
    };

    // SAFETY: MFStartup/MFShutdown bracket every MF call in this process; ref-counted by MF itself,
    // safe to call repeatedly. MFSTARTUP_FULL loads the full MF platform (needed for MFTEnumEx).
    unsafe {
        MFStartup(
            windows::Win32::Media::MediaFoundation::MF_VERSION,
            MFSTARTUP_FULL,
        )
    }
    .map_err(|e| Error::windows("MFStartup", e))?;

    let result: Result<Vec<EncoderMft>> = (|| {
        let mut activates: *mut Option<IMFActivate> = std::ptr::null_mut();
        let mut count: u32 = 0;
        // SAFETY: `output_type` outlives the call; `activates`/`count` are valid out-params MF
        // fills in. The array it allocates is freed below with CoTaskMemFree.
        unsafe {
            MFTEnumEx(
                MFT_CATEGORY_VIDEO_ENCODER,
                MFT_ENUM_FLAG(MFT_ENUM_FLAG_HARDWARE.0 | MFT_ENUM_FLAG_SORTANDFILTER.0),
                None,
                Some(&output_type as *const _),
                &mut activates,
                &mut count,
            )
        }
        .map_err(|e| Error::windows("MFTEnumEx", e))?;

        let mut out = Vec::with_capacity(count as usize);
        if !activates.is_null() {
            // SAFETY: MF allocated exactly `count` contiguous `Option<IMFActivate>` entries.
            let slice = unsafe { std::slice::from_raw_parts(activates, count as usize) };
            for entry in slice {
                let Some(activate) = entry else { continue };
                // SAFETY: `activate` is a live IMFActivate from the array above.
                // windows-rs 0.62's GetAllocatedString fills a PWSTR + length and returns (); the
                // string is CoTaskMemAlloc'd and is ours to free after copying it.
                let mut name_ptr = windows::core::PWSTR::null();
                let mut name_len = 0u32;
                let name = match unsafe {
                    activate.GetAllocatedString(
                        &MFT_FRIENDLY_NAME_Attribute,
                        &mut name_ptr,
                        &mut name_len,
                    )
                } {
                    Ok(()) if !name_ptr.is_null() => {
                        // SAFETY: NUL-terminated wide string owned by this call site.
                        let s = unsafe { name_ptr.to_string() }.unwrap_or_default();
                        // SAFETY: CoTaskMemAlloc'd above; freed once here.
                        unsafe { CoTaskMemFree(Some(name_ptr.0 as *const _)) };
                        s
                    }
                    _ => "(unnamed)".to_string(),
                };
                let clsid = unsafe {
                    activate.GetGUID(
                        &windows::Win32::Media::MediaFoundation::MFT_TRANSFORM_CLSID_Attribute,
                    )
                }
                .unwrap_or_default();
                let d3d11_aware =
                    unsafe { activate.GetUINT32(&MF_SA_D3D11_AWARE) }.unwrap_or(0) != 0;
                out.push(EncoderMft {
                    codec,
                    friendly_name: name,
                    clsid,
                    d3d11_aware,
                });
            }
            // SAFETY: freeing the array MFTEnumEx allocated with CoTaskMemAlloc, once per entry's
            // IMFActivate having been read via the typed slice above (the Option<IMFActivate>
            // values themselves release their COM references on drop before this runs, since
            // `slice`/`entry` go out of scope at the end of the loop above).
            unsafe { CoTaskMemFree(Some(activates as *const _)) };
        }
        Ok(out)
    })();

    // SAFETY: balances the MFStartup above regardless of success, so a probe error never leaks
    // the MF platform's startup refcount.
    unsafe { MFShutdown() }.map_err(|e| Error::windows("MFShutdown", e))?;
    result
}

#[cfg(not(windows))]
pub fn list_hardware_encoders(_codec: Codec) -> Result<Vec<EncoderMft>> {
    Err(Error::Unsupported("Media Foundation needs Windows".into()))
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
