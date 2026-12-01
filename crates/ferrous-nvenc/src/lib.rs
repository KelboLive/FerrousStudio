//! In-process NVENC (NVIDIA's hardware encoder), driven straight from the compositor's Direct3D 12
//! device, the way OBS does it: the finished picture is encoded where it already is, on the GPU,
//! instead of being copied to system memory and piped to an FFmpeg process. FFmpeg then only gets
//! the small compressed stream to put in a file or send to a server.
//!
//! `nvEncodeAPI64.dll` comes with the NVIDIA driver and is loaded at run time, so Ferrous starts
//! normally on PCs without it and keeps using the FFmpeg path there.
//!
//! When the compositor can deliver NV12 at the encoded size, `encoder::GpuEncoder` accepts it as a
//! shared ring (`encoder::GpuEncoder::new_with_nv12_slots`) or as caller-owned shared handles
//! (`encoder::GpuEncoder::new_with_shared_nv12`) and copies NV12 -> NV12, with no BGRA -> NV12
//! video-processor pass. The BGRA canvas path remains the default and the fallback.

#[cfg(windows)]
pub mod encoder;
pub mod sys;

use std::ffi::c_void;
use std::ptr;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use parking_lot::Mutex;

use sys::*;

/// `NVENCAPI_STRUCT_VERSION(v)` from the header (a macro, so bindgen can't emit it).
pub const fn struct_ver(v: u32) -> u32 {
    NVENCAPI_VERSION | (v << 16) | (0x7 << 28)
}

const fn guid(d1: u32, d2: u16, d3: u16, d4: [u8; 8]) -> GUID {
    GUID {
        Data1: d1 as _,
        Data2: d2,
        Data3: d3,
        Data4: d4,
    }
}

// GUIDs are `static const` in the header (not exported by the DLL), so they are spelled out here.
pub const CODEC_H264: GUID = guid(
    0x6bc82762,
    0x4e63,
    0x4ca4,
    [0xaa, 0x85, 0x1e, 0x50, 0xf3, 0x21, 0xf6, 0xbf],
);
pub const CODEC_HEVC: GUID = guid(
    0x790cdc88,
    0x4522,
    0x4d7b,
    [0x94, 0x25, 0xbd, 0xa9, 0x97, 0x5f, 0x76, 0x03],
);
pub const CODEC_AV1: GUID = guid(
    0x0a352289,
    0x0aa7,
    0x4759,
    [0x86, 0x2d, 0x5d, 0x15, 0xcd, 0x16, 0xd2, 0x54],
);

fn same(a: &GUID, b: &GUID) -> bool {
    a.Data1 == b.Data1 && a.Data2 == b.Data2 && a.Data3 == b.Data3 && a.Data4 == b.Data4
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Codec {
    H264,
    Hevc,
    Av1,
}

impl Codec {
    pub fn guid(self) -> GUID {
        match self {
            Codec::H264 => CODEC_H264,
            Codec::Hevc => CODEC_HEVC,
            Codec::Av1 => CODEC_AV1,
        }
    }
}

/// How the encoder should spend its bits.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Rate {
    /// Constant bitrate (streaming), kbps.
    Cbr(u32),
    /// Variable bitrate around a target, kbps, with headroom for complex scenes.
    Vbr(u32),
    /// Constant quality (NVENC's CQ, 1–51; lower is better), for recordings.
    Quality(u8),
    /// Fixed quantiser.
    Cqp(u8),
}

/// NVENC tuning profile. `Hq` is what Ferrous has always used; `Ll`/`Ull` trade a little quality
/// for frame pacing and latency.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Tuning {
    /// High quality (the historical default).
    #[default]
    Hq,
    /// Low latency.
    Ll,
    /// Ultra-low latency.
    Ull,
}

/// Two-pass analysis. The first pass can run at quarter or full resolution.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Multipass {
    /// Single pass (the historical live-stream default).
    #[default]
    Off,
    /// Quarter-resolution first pass: cheap and the best throughput on this GPU.
    Qres,
    /// Full-resolution first pass: more quality for recordings, noticeably slower.
    Full,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Config {
    pub codec: Codec,
    /// Canvas size (what the compositor draws).
    pub input: (u32, u32),
    /// Encoded size (even); the video processor scales when it differs.
    pub output: (u32, u32),
    pub fps: u32,
    pub rate: Rate,
    /// NVENC preset 1-7 (p1 fastest, p7 best).
    pub preset: u8,
    pub keyframe_interval_frames: u32,
    /// Look-ahead depth in frames (0 = off; 8/16/20 are the useful values). NVENC allows
    /// 0..=(31 - B-frames). Look-ahead spends latency and GPU time for a better bit distribution:
    /// recordings yes, live streams no.
    pub lookahead_depth: u32,
    /// Spatial adaptive quantisation (historically always on).
    pub aq: bool,
    /// Spatial AQ strength, 1 (low) - 15 (aggressive); NVIDIA's own default is 8.
    pub aq_strength: u8,
    /// Two-pass analysis mode (historically chosen from the preset when enabled).
    pub multipass: Multipass,
    /// B-frames between reference frames (H.264/HEVC; AV1 ignores it). More efficient, one frame
    /// more latency each.
    pub bframes: u32,
    /// B-frames used as references (HEVC with two or more B-frames, on GPUs that support it): better
    /// quality for the same size. Only recordings ask for it; live streams keep it off for now.
    pub b_ref: bool,
    /// NVENC tuning profile.
    pub tuning: Tuning,
}

/// What to do with a new [`Config`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reconfigured {
    /// The live NVENC session was updated in place with `nvEncReconfigureEncoder`; encoding
    /// continues without a new session (one forced IDR, then continuous PTS).
    Reconfigured,
    /// The change alters the session's structure (codec, size, preset, frame rate, GOP, B-frame
    /// references, or a deeper look-ahead/B-frame pipeline than the allocated buffers): the caller
    /// must build a new encoder. Nothing was changed, so the live session is still usable.
    NeedsReinit,
}

impl Config {
    /// Look-ahead depth the session may use: the configured depth, capped at what NVENC accepts
    /// with the effective B-frame count (`0..=(31 - B-frames)`).
    pub fn effective_lookahead_depth(&self) -> u32 {
        let max = 31u32.saturating_sub(self.effective_bframes());
        self.lookahead_depth.min(max)
    }

    /// B-frames the encoder actually uses (AV1 has none; H.264/HEVC cap at 4).
    pub fn effective_bframes(&self) -> u32 {
        if self.codec == Codec::Av1 {
            0
        } else {
            self.bframes.min(4)
        }
    }

    /// Whether `new` can be applied to a live session that is running `self`, using
    /// `nvEncReconfigureEncoder`, or needs a new session.
    ///
    /// In-place changes are the ones that only touch rate control: bitrate, rate-control mode/VBV,
    /// look-ahead depth (shrinking), adaptive quantisation (on/off or strength), multipass and
    /// B-frame depth (shrinking, within the buffers already allocated). Everything that changes the
    /// session's structure - codec, canvas/encoded size, frame rate, preset, tuning, keyframe
    /// interval, B-frames-as-references - needs a reinit. A deeper look-ahead/B-frame pipeline also
    /// needs a reinit, because the pool of NVENC surfaces and bitstream buffers is sized from the
    /// depth at session creation and cannot be resized while pictures are in flight.
    pub fn reconfigure_plan(&self, new: &Config) -> ReconfigurePlan {
        // Things that describe the session itself rather than its bitrate.
        if self.codec != new.codec
            || self.input != new.input
            || self.output != new.output
            || self.fps != new.fps
            || self.preset != new.preset
            || self.tuning != new.tuning
            || self.keyframe_interval_frames != new.keyframe_interval_frames
            || self.b_ref != new.b_ref
        {
            return ReconfigurePlan::NeedsReinit;
        }
        // The surface/bitstream pool was allocated for this depth; growing it mid-stream would move
        // buffers that submitted pictures still reference.
        if new.effective_lookahead_depth() + new.effective_bframes()
            > self.effective_lookahead_depth() + self.effective_bframes()
        {
            return ReconfigurePlan::NeedsReinit;
        }
        // A deeper B-frame reorder needs a larger DTS offset; the worker keeps the offset it started
        // with so decode timestamps stay monotonic, so a deeper reorder can only come with a reinit.
        if new.effective_bframes() > self.effective_bframes() {
            return ReconfigurePlan::NeedsReinit;
        }
        ReconfigurePlan::InPlace
    }
}

/// The outcome of [`Config::reconfigure_plan`], without a running encoder.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReconfigurePlan {
    /// `nvEncReconfigureEncoder` can apply the change.
    InPlace,
    /// A new encoder session is needed.
    NeedsReinit,
}

/// Split-frame encoding: one compressed picture whose strips are encoded by several NVENC engines
/// at once. Not applicable to H.264. It does not change the picture, only how fast it is produced,
/// but the driver owns the strip layout, so `Auto` lets it decide (its default).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SplitEncode {
    /// Let the driver decide (it only splits when it has several engines and the settings suit).
    #[default]
    Auto,
    /// Force split-frame encoding when the GPU has more than one NVENC engine.
    On,
    /// Never split, even on a multi-engine GPU.
    Off,
}

/// What split-frame encoding the live session negotiated.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SplitMode {
    /// Split encoding is off (configured off, one engine, or not applicable to the codec).
    Off,
    /// Split encoding is allowed; the driver decides per picture.
    Auto,
    /// Split encoding is forced across the available engines.
    Forced,
}

/// Thread priority for the encoder's worker, the closest thing NVENC has to `NV_ENC_PRIO_HIGH`:
/// the API exposes no session-priority parameter at all (only a reserved, ignored `priorityID` in
/// the MVC picture params), so the OS scheduler is the lever that exists.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Priority {
    /// High, the default (see [`EncoderOptions::priority`]).
    #[default]
    Auto,
    /// Leave the thread at normal priority.
    Normal,
    /// Raise the worker thread to `THREAD_PRIORITY_HIGHEST`.
    High,
}

impl Priority {
    /// The priority that will actually be used (`Auto` means high).
    pub fn effective(self) -> Priority {
        match self {
            Priority::Auto => Priority::High,
            p => p,
        }
    }
}

/// Tunables that are not part of the bitstream recipe. They default to what Ferrous uses; the
/// engine only needs to touch them to experiment.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EncoderOptions {
    /// Shared canvas slots (2–8). More slots let the renderer keep drawing while the encoder is a
    /// little behind, at the cost of one canvas texture and up to one frame of latency each.
    /// Measured with a 300 ms encoder stall in 4 s at 60 fps (`slot_count_repeat_rate` in
    /// `encoder.rs`): three slots repeated 29 of 240 pictures, four 23 and six 17, with mean
    /// submission-to-packet latency of 72, 74 and 77 ms. Four is the default: it removes a fifth of
    /// the repeats for one extra texture and under 2 ms of latency.
    ///
    /// [`crate::encoder::GpuEncoder::new_with_nv12_slots`] uses the same count as the depth of its
    /// shared NV12 ring. [`crate::encoder::GpuEncoder::new_with_shared_nv12`] uses the caller's handle
    /// count instead.
    pub slots: usize,
    /// Split-frame encoding policy.
    pub split_encode: SplitEncode,
    /// Worker thread priority.
    pub priority: Priority,
}

impl Default for EncoderOptions {
    fn default() -> Self {
        Self {
            slots: DEFAULT_SLOTS,
            split_encode: SplitEncode::Auto,
            priority: Priority::Auto,
        }
    }
}

impl EncoderOptions {
    /// Clamps the slot count into the supported range (a renderer can only hold so many textures,
    /// and one slot cannot work at all: the encoder would always hold the slot being filled).
    pub fn sanitized(self) -> Self {
        Self {
            slots: self.slots.clamp(MIN_SLOTS, MAX_SLOTS),
            ..self
        }
    }
}

/// Default number of shared canvas slots. Four (rather than the previous three) was measured to
/// remove a fifth of the repeats under a deliberately jittery encoder at 60 fps (a 300 ms stall in
/// 4 s: 3 slots → 29 repeats of 240 pictures, 4 → 23, 6 → 17; mean latency 72, 74, 77 ms) for one
/// extra canvas texture. Six trims more repeats but costs two more textures and ~5 ms of latency.
pub const DEFAULT_SLOTS: usize = 4;
/// Fewest usable canvas slots: one being written, one being converted.
pub const MIN_SLOTS: usize = 2;
/// Most canvas slots the renderer will be asked to keep alive.
pub const MAX_SLOTS: usize = 8;

/// Counters the engine shows and logs.
#[derive(Default)]
pub struct Stats {
    pub frames: AtomicU64,
    pub repeats: AtomicU64,
    /// Frames the render thread had to leave out because the encoder was behind.
    pub skipped: AtomicU64,
    pub bytes: AtomicU64,
    /// In-place reconfigurations applied to the live session (no new session was created).
    pub reconfigures: AtomicU64,
    /// Pictures copied from the compositor's shared NV12 texture (no video-processor pass).
    pub nv12_copies: AtomicU64,
    pub failed: AtomicBool,
    pub error: Mutex<String>,
}

impl Stats {
    pub fn fail(&self, e: impl std::fmt::Display) {
        log::error!("GPU encoder: {e}");
        *self.error.lock() = e.to_string();
        self.failed.store(true, Ordering::Relaxed);
    }
}

/// Where compressed frames go. Returning false stops the encoder (the output has ended).
pub type Sink = Box<dyn FnMut(Packet<'_>) -> bool + Send>;

/// One compressed frame, in decode order.
#[derive(Clone, Copy, Debug)]
pub struct Packet<'a> {
    pub data: &'a [u8],
    /// Display position, in frames from the first.
    pub pts: u64,
    /// Decode position, in frames (may start negative with B-frames); never after `pts`.
    pub dts: i64,
    pub keyframe: bool,
}

/// The driver's NVENC entry points.
pub struct Api {
    _lib: libloading::Library,
    pub f: NV_ENCODE_API_FUNCTION_LIST,
    /// Highest API version the driver supports, as `major.minor`.
    pub driver_version: (u32, u32),
}

// The function list is a table of plain C function pointers into the driver DLL.
unsafe impl Send for Api {}
unsafe impl Sync for Api {}

pub(crate) fn check(what: &str, s: NVENCSTATUS) -> anyhow::Result<()> {
    if s == _NVENCSTATUS_NV_ENC_SUCCESS {
        Ok(())
    } else {
        anyhow::bail!("NVENC {what} failed (status {s})")
    }
}

impl Api {
    /// Loads the driver's NVENC library, or explains why it can't be used.
    pub fn load() -> anyhow::Result<Self> {
        let name = if cfg!(windows) {
            "nvEncodeAPI64.dll"
        } else {
            "libnvidia-encode.so.1"
        };
        // SAFETY: loading the NVIDIA driver's own library; it has no initialisers we depend on.
        let lib = unsafe { libloading::Library::new(name) }
            .map_err(|e| anyhow::anyhow!("no NVIDIA encoder driver ({name}): {e}"))?;
        type GetMax = unsafe extern "C" fn(*mut u32) -> NVENCSTATUS;
        type Create = unsafe extern "C" fn(*mut NV_ENCODE_API_FUNCTION_LIST) -> NVENCSTATUS;
        // SAFETY: symbol types match the header's declarations.
        let (get_max, create) = unsafe {
            (
                *lib.get::<GetMax>(b"NvEncodeAPIGetMaxSupportedVersion\0")?,
                *lib.get::<Create>(b"NvEncodeAPICreateInstance\0")?,
            )
        };
        let mut v = 0u32;
        // SAFETY: writes one u32.
        check("version query", unsafe { get_max(&mut v) })?;
        let driver_version = (v >> 4, v & 0xf);
        let ours = (NVENCAPI_MAJOR_VERSION, NVENCAPI_MINOR_VERSION);
        if driver_version < ours {
            anyhow::bail!("the NVIDIA driver supports encoder API {}.{}, Ferrous Studio needs {}.{}: update the driver", driver_version.0, driver_version.1, ours.0, ours.1);
        }
        // SAFETY: the list is plain data (u32s, pointers); all-zero is its documented initial state.
        let mut f: NV_ENCODE_API_FUNCTION_LIST = unsafe { std::mem::zeroed() };
        f.version = struct_ver(2);
        // SAFETY: fills the function table.
        check("create instance", unsafe { create(&mut f) })?;
        Ok(Self {
            _lib: lib,
            f,
            driver_version,
        })
    }

    /// Opens an encode session on a Direct3D 12 device (`ID3D12Device*`).
    ///
    /// # Safety
    /// `device` must be a live `ID3D12Device` (or `ID3D11Device`) pointer for the session's lifetime.
    pub unsafe fn open(&self, device: *mut c_void) -> anyhow::Result<Session<'_>> {
        let mut p: NV_ENC_OPEN_ENCODE_SESSION_EX_PARAMS = std::mem::zeroed();
        p.version = struct_ver(1);
        p.deviceType = _NV_ENC_DEVICE_TYPE_NV_ENC_DEVICE_TYPE_DIRECTX;
        p.device = device;
        p.apiVersion = NVENCAPI_VERSION;
        let mut enc = ptr::null_mut();
        let open = self
            .f
            .nvEncOpenEncodeSessionEx
            .ok_or_else(|| anyhow::anyhow!("NVENC: no open-session entry"))?;
        check("open session", open(&mut p, &mut enc))?;
        Ok(Session { api: self, enc })
    }
}

/// One encoder session; closed on drop.
pub struct Session<'a> {
    pub api: &'a Api,
    pub enc: *mut c_void,
}

impl Session<'_> {
    /// Codecs this GPU can encode.
    pub fn codecs(&self) -> anyhow::Result<Vec<Codec>> {
        let f = &self.api.f;
        let (count_fn, list_fn) = (
            f.nvEncGetEncodeGUIDCount
                .ok_or_else(|| anyhow::anyhow!("no GUID count"))?,
            f.nvEncGetEncodeGUIDs
                .ok_or_else(|| anyhow::anyhow!("no GUID list"))?,
        );
        let mut n = 0u32;
        // SAFETY: valid session; writes one u32.
        check("codec count", unsafe { count_fn(self.enc, &mut n) })?;
        let mut guids = vec![guid(0, 0, 0, [0; 8]); n as usize];
        let mut got = 0u32;
        // SAFETY: the buffer holds `n` GUIDs.
        check("codec list", unsafe {
            list_fn(self.enc, guids.as_mut_ptr(), n, &mut got)
        })?;
        guids.truncate(got as usize);
        Ok([Codec::H264, Codec::Hevc, Codec::Av1]
            .into_iter()
            .filter(|c| guids.iter().any(|g| same(g, &c.guid())))
            .collect())
    }
}

impl Drop for Session<'_> {
    fn drop(&mut self) {
        if let Some(destroy) = self.api.f.nvEncDestroyEncoder {
            // SAFETY: the session was opened by this API and is destroyed once.
            unsafe { destroy(self.enc) };
        }
    }
}

/// Stage 1 check: can NVENC run in-process on this device? Logs the answer either way.
///
/// # Safety
/// `device` must be a live `ID3D12Device` pointer.
pub unsafe fn probe(device: *mut c_void) -> Option<Vec<Codec>> {
    let api = match Api::load() {
        Ok(a) => a,
        Err(e) => {
            log::info!("in-process NVENC unavailable: {e}");
            return None;
        }
    };
    let result = api.open(device).and_then(|s| s.codecs());
    match result {
        Ok(c) => {
            log::info!(
                "in-process NVENC ready on the compositor's GPU (driver API {}.{}): {:?}",
                api.driver_version.0,
                api.driver_version.1,
                c
            );
            Some(c)
        }
        Err(e) => {
            log::warn!("in-process NVENC failed to open on the compositor's GPU: {e}");
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn struct_versions_match_the_header() {
        // NV_ENCODE_API_FUNCTION_LIST_VER for API 13.1.
        assert_eq!(struct_ver(2), NVENCAPI_VERSION | (2 << 16) | 0x7000_0000);
        assert_eq!(NVENCAPI_VERSION, 13 | (1 << 24));
    }

    #[test]
    fn missing_driver_is_an_error_not_a_crash() {
        if Api::load().is_err() {
            // Expected on machines without an NVIDIA driver.
        }
    }

    /// The streaming default: H.264, 1080p, CBR, P5, 2 s GOP, no look-ahead, no B-frames.
    fn base() -> Config {
        Config {
            codec: Codec::H264,
            input: (1920, 1080),
            output: (1920, 1080),
            fps: 60,
            rate: Rate::Cbr(6000),
            preset: 5,
            keyframe_interval_frames: 120,
            lookahead_depth: 0,
            aq: true,
            aq_strength: 8,
            multipass: Multipass::Off,
            bframes: 0,
            b_ref: false,
            tuning: Tuning::Hq,
        }
    }

    #[test]
    fn bitrate_and_rate_control_changes_are_in_place() {
        let old = base();
        for rate in [
            Rate::Cbr(3000),
            Rate::Vbr(8000),
            Rate::Quality(20),
            Rate::Cqp(18),
        ] {
            let new = Config { rate, ..base() };
            assert_eq!(
                old.reconfigure_plan(&new),
                ReconfigurePlan::InPlace,
                "{:?} should be a live reconfigure",
                new.rate
            );
        }
        // VBV, AQ (on/off or strength) and multipass are all rate-control knobs.
        for new in [
            Config {
                multipass: Multipass::Qres,
                ..base()
            },
            Config {
                multipass: Multipass::Full,
                ..base()
            },
            Config {
                aq: false,
                ..base()
            },
            Config {
                aq_strength: 12,
                ..base()
            },
        ] {
            assert_eq!(
                old.reconfigure_plan(&new),
                ReconfigurePlan::InPlace,
                "an RC-only change needs no new session"
            );
        }
    }

    #[test]
    fn structure_changes_need_a_reinit() {
        let old = base();
        for new in [
            Config {
                codec: Codec::Hevc,
                ..base()
            },
            Config {
                codec: Codec::Av1,
                ..base()
            },
            Config {
                output: (1280, 720),
                ..base()
            },
            Config {
                input: (1280, 720),
                output: (1280, 720),
                ..base()
            },
            Config {
                preset: 7,
                ..base()
            },
            Config {
                tuning: Tuning::Ll,
                ..base()
            },
            Config { fps: 30, ..base() },
            Config {
                keyframe_interval_frames: 60,
                ..base()
            },
        ] {
            assert_eq!(
                old.reconfigure_plan(&new),
                ReconfigurePlan::NeedsReinit,
                "a structural change was accepted as a live reconfigure"
            );
        }
    }

    #[test]
    fn bframe_reference_change_needs_a_reinit() {
        let old = Config {
            codec: Codec::Hevc,
            bframes: 2,
            ..base()
        };
        let new = Config {
            b_ref: true,
            ..old.clone()
        };
        assert_eq!(old.reconfigure_plan(&new), ReconfigurePlan::NeedsReinit);
    }

    #[test]
    fn lookahead_and_bframe_depth_can_shrink_in_place_but_not_grow() {
        let deep = Config {
            lookahead_depth: 20,
            bframes: 2,
            ..base()
        };
        // 20 + 2 = 22 buffers are allocated; anything that fits is fine.
        for new in [
            Config {
                lookahead_depth: 0,
                bframes: 0,
                ..base()
            },
            Config {
                lookahead_depth: 0,
                bframes: 2,
                ..base()
            },
            Config {
                lookahead_depth: 20,
                bframes: 0,
                ..base()
            },
        ] {
            assert_eq!(deep.reconfigure_plan(&new), ReconfigurePlan::InPlace);
        }
        let shallow = Config {
            lookahead_depth: 0,
            bframes: 0,
            ..base()
        };
        let deeper = Config {
            lookahead_depth: 20,
            bframes: 0,
            ..base()
        };
        assert_eq!(
            shallow.reconfigure_plan(&deeper),
            ReconfigurePlan::NeedsReinit,
            "a deeper look-ahead needs more NVENC buffers than the session has"
        );
        // Two B-frames on top of the look-ahead is still 22, which fits the pre-allocated pool.
        let same_total = Config {
            lookahead_depth: 20,
            bframes: 2,
            ..base()
        };
        assert_eq!(deep.reconfigure_plan(&same_total), ReconfigurePlan::InPlace);
        // Deeper reordering would need a bigger DTS offset than the worker uses for the session.
        let shallow_lookahead = Config {
            lookahead_depth: 20,
            bframes: 0,
            ..base()
        };
        let deeper_bframes = Config {
            lookahead_depth: 0,
            bframes: 2,
            ..base()
        };
        assert_eq!(
            shallow_lookahead.reconfigure_plan(&deeper_bframes),
            ReconfigurePlan::NeedsReinit,
            "a deeper B-frame reorder needs a reinit for the DTS offset"
        );
    }

    #[test]
    fn a_deeper_lookahead_at_the_same_depth_budget_fits() {
        // 0 -> 8 while B-frames shrink 2 -> 0: the total depth (8) is still within the 20 allocated
        // for the old look-ahead, so the buffers are there.
        let old = Config {
            lookahead_depth: 20,
            bframes: 2,
            ..base()
        };
        let new = Config {
            lookahead_depth: 8,
            bframes: 0,
            ..base()
        };
        assert_eq!(old.reconfigure_plan(&new), ReconfigurePlan::InPlace);
    }

    #[test]
    fn lookahead_depth_is_capped_to_what_nvenc_accepts() {
        // NVENC allows 0..=(31 - B-frames).
        let cfg = Config {
            lookahead_depth: 31,
            bframes: 4,
            ..base()
        };
        assert_eq!(cfg.effective_lookahead_depth(), 27);
        let cfg = Config {
            lookahead_depth: 20,
            bframes: 0,
            ..base()
        };
        assert_eq!(cfg.effective_lookahead_depth(), 20);
        // AV1 has no B-frames, so the cap is 31 there even if a B-frame count is set.
        let cfg = Config {
            codec: Codec::Av1,
            lookahead_depth: 31,
            bframes: 4,
            ..base()
        };
        assert_eq!(cfg.effective_bframes(), 0);
        assert_eq!(cfg.effective_lookahead_depth(), 31);
    }

    #[test]
    fn av1_ignores_the_bframe_count_when_measuring_depth() {
        let old = Config {
            codec: Codec::Av1,
            bframes: 4,
            ..base()
        };
        let new = Config {
            codec: Codec::Av1,
            bframes: 0,
            ..base()
        };
        // AV1 has no B-frames, so the requested depth is irrelevant and both are 0 deep.
        assert_eq!(old.effective_bframes(), 0);
        assert_eq!(old.reconfigure_plan(&new), ReconfigurePlan::InPlace);
    }

    #[test]
    fn slot_count_is_clamped_to_the_supported_range() {
        assert_eq!(
            EncoderOptions {
                slots: 0,
                ..EncoderOptions::default()
            }
            .sanitized()
            .slots,
            MIN_SLOTS
        );
        assert_eq!(
            EncoderOptions {
                slots: 1,
                ..EncoderOptions::default()
            }
            .sanitized()
            .slots,
            MIN_SLOTS
        );
        assert_eq!(
            EncoderOptions {
                slots: 64,
                ..EncoderOptions::default()
            }
            .sanitized()
            .slots,
            MAX_SLOTS
        );
        assert_eq!(EncoderOptions::default().slots, DEFAULT_SLOTS);
        let defaults = EncoderOptions::default();
        assert_eq!(defaults.split_encode, SplitEncode::Auto);
        assert_eq!(defaults.priority.effective(), Priority::High);
    }
}
