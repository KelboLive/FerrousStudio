//! The encode path's unsafe/COM surface, isolated in this one module (req #2: "Separate the unsafe
//! surface into ONE module").
//!
//! Every function here is a stub returning [`Error::Unimplemented`] (or, for `#[cfg(not(windows))]`,
//! [`Error::Unsupported`]): per the brief, nothing in this module may guess at the IMFTransform
//! negotiation sequence, the DXGI device-manager handshake, or the timestamp/rate-control mapping
//! without a machine to check it against. Filling these in is `docs/archive/wip/mf-encode/PLAN.md` steps
//! 2-5, done by whoever has `cargo test -p ferrous-mf-encode` to run.
//!
//! Each stub names the call sequence it will need, so filling it in is "verify and wire up", not
//! "design from scratch".

use crate::{Config, Error, Result};

/// A picture to submit for encoding. Mirrors `ferrous_nvenc`'s picture submission (D3D11 texture
/// preferred, NV12/BGRA fallback — req #18).
pub enum PictureInput<'a> {
    /// A `ID3D11Texture2D*` already on the chosen adapter (zero-copy path). The pointer is an
    /// `ID3D11Texture2D` COM interface pointer, borrowed for the call only.
    D3D11Texture {
        texture: *mut std::ffi::c_void,
        /// Subresource/array index, for a texture array (e.g. a DXGI keyed-mutex swap texture).
        subresource: u32,
    },
    Nv12(&'a [u8]),
    Bgra(&'a [u8]),
}

/// An open hardware-encoder MFT session on one adapter. Everything here is unimplemented; see the
/// module doc comment.
pub struct MftSession {
    _config: Config,
}

impl MftSession {
    /// Opens the hardware encoder MFT for `config.codec` on the adapter `config.adapter_luid`
    /// names (or [`crate::probe::Report::preferred_adapter`]'s pick if `None`), and negotiates
    /// input/output media types.
    ///
    /// TODO(verify) call sequence this will need:
    /// 1. `CoCreateInstance(clsid_from_probe, ..., CLSCTX_INPROC_SERVER, IMFTransform)` — probing
    ///    found the CLSID (`probe::EncoderMft::clsid`); this activates it. (Some hardware MFTs are
    ///    instead activated via `IMFActivate::ActivateObject`, keeping the `IMFActivate` from
    ///    `MFTEnumEx` alive instead of re-deriving a CLSID — check which this MFT expects before
    ///    assuming `CoCreateInstance` works.)
    /// 2. Create an `ID3D11Device` on the chosen adapter (`D3D11CreateDevice` with
    ///    `pAdapter = Some(adapter)`, `BGRA_SUPPORT | VIDEO_SUPPORT` flags) and an
    ///    `IMFDXGIDeviceManager` (`MFCreateDXGIDeviceManager`), then
    ///    `IMFTransform::ProcessMessage(MFT_MESSAGE_SET_D3D_MANAGER, device_manager_handle)` so the
    ///    MFT encodes on that device, not whichever one it defaults to.
    /// 3. Build output media type (`MFCreateMediaType`, `MF_MT_MAJOR_TYPE=Video`,
    ///    `MF_MT_SUBTYPE=H264/HEVC`, `MF_MT_AVG_BITRATE`, `MF_MT_FRAME_SIZE`, `MF_MT_FRAME_RATE`,
    ///    `MF_MT_INTERLACE_MODE=Progressive`), call `SetOutputType` before `SetInputType` (MF's
    ///    documented order for this MFT category).
    /// 4. Build input media type (`MF_MT_SUBTYPE = NV12` or `MFVideoFormat_ARGB32` for the BGRA
    ///    fallback; `MF_MT_FRAME_SIZE` = `config.input`), call `SetInputType`.
    /// 5. `ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING)` then
    ///    `ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM)`.
    ///
    /// Docs: <https://learn.microsoft.com/en-us/windows/win32/medfound/hardware-video-encoder>.
    pub fn open(config: Config) -> Result<Self> {
        let _ = &config;
        Err(Error::Unimplemented(format!(
            "MftSession::open({:?} on adapter {:?}): MFT activation + D3D manager binding + media \
             type negotiation not yet written, see interop.rs doc comment",
            config.codec, config.adapter_luid
        )))
    }

    /// Submits one picture. Bounded input queue with backpressure (req #2) belongs in `lib.rs`'s
    /// `Encoder`, which calls this once a slot is free — this method itself is the single blocking
    /// MFT call.
    ///
    /// TODO(verify) call sequence:
    /// 1. Wrap `picture` as an `IMFSample` holding one `IMFMediaBuffer`:
    ///    `MFCreateDXGISurfaceBuffer(ID3D11Texture2D, subresource, false, &buffer)` for the
    ///    zero-copy D3D11 path (req #34: "zero-copy from a shared texture where the MFT allows it");
    ///    `MFCreateMemoryBuffer` + `Lock`/`Unlock`/`memcpy` only for the NV12/BGRA fallback, which
    ///    is the one place this backend may add a CPU read-back, unlike the normal path.
    /// 2. `IMFSample::SetSampleTime(pts_100ns)` and `SetSampleDuration(1 / fps, in 100-ns units)` —
    ///    req #35's "correct timestamp handling (100-ns units)"; `pts` here is in frames (matching
    ///    `ferrous_nvenc::Packet::pts`), so the conversion is `pts * 10_000_000 / config.fps`.
    /// 3. `IMFTransform::ProcessInput(0, sample, 0)`. `MF_E_NOTACCEPTING` means the MFT's input
    ///    queue is full: that is this crate's backpressure signal (req #35: "a bounded input queue
    ///    with backpressure"), not an error to propagate.
    /// 4. Drain available output: loop `ProcessOutput` while it returns a sample, map each to
    ///    [`crate::Packet`] (`GetSampleTime` → `pts`; DTS needs `MFSampleExtension_DecodeTimestamp`
    ///    if the MFT sets it, else reorder from PTS order like `ferrous-nvenc` does for B-frames;
    ///    `MFSampleExtension_CleanPoint` → `keyframe`), and hand each to the configured [`Sink`].
    ///
    /// Docs: <https://learn.microsoft.com/en-us/windows/win32/api/mftransform/nf-mftransform-imftransform-processinput>.
    pub fn submit_picture(&mut self, picture: PictureInput<'_>, pts: u64) -> Result<()> {
        let _ = (picture, pts);
        Err(Error::Unimplemented(
            "MftSession::submit_picture: ProcessInput/ProcessOutput loop not yet written".into(),
        ))
    }

    /// `IMFTransform::ProcessMessage(MFT_MESSAGE_COMMAND_FLUSH)` to request an IDR on the next
    /// submitted picture (the MF encoder categories use the flush message for this, not a
    /// per-sample attribute — TODO(verify) against this specific MFT, some hardware encoders
    /// instead want `CODECAPI_AVEncVideoForceKeyFrame` via `ICodecAPI::SetValue`, which needs
    /// `IMFTransform::QueryInterface::<ICodecAPI>()` first).
    pub fn request_idr(&mut self) -> Result<()> {
        Err(Error::Unimplemented(
            "MftSession::request_idr: ICodecAPI::SetValue(CODECAPI_AVEncVideoForceKeyFrame) vs. \
             MFT_MESSAGE_COMMAND_FLUSH not yet decided for this MFT"
                .into(),
        ))
    }

    /// `ProcessMessage(MFT_MESSAGE_NOTIFY_END_OF_STREAM)` then drain remaining `ProcessOutput`
    /// calls until `MF_E_TRANSFORM_NEED_MORE_INPUT`, then
    /// `ProcessMessage(MFT_MESSAGE_NOTIFY_END_STREAMING)`. Req #40: "a clean stop that does not
    /// hang" — the drain loop needs a bounded retry count, since a wedged hardware MFT must not
    /// block the engine's stop path forever.
    pub fn stop_flush(&mut self) -> Result<()> {
        Err(Error::Unimplemented(
            "MftSession::stop_flush: end-of-stream drain loop not yet written".into(),
        ))
    }
}

/// Maps `ferrous_mf_encode::Rate` to this MFT's rate-control attributes
/// (`CODECAPI_AVEncCommonRateControlMode` + `CODECAPI_AVEncCommonMeanBitRate` /
/// `CODECAPI_AVEncCommonQuality`, via `ICodecAPI`, queried off the `IMFTransform`).
///
/// TODO(verify): which `eAVEncCommonRateControlMode` values this MFT actually implements —
/// Intel/AMD hardware encoders commonly support CBR and a quality/VBR mode but not all of NVENC's
/// four; req #3 says "document the mapping and the quality implications honestly", so this must
/// report `Error::Encoder` for a mode the MFT's `ICodecAPI::IsSupported` rejects rather than
/// silently falling back to a different one.
pub fn rate_control_attributes(_rate: crate::Rate) -> Result<()> {
    Err(Error::Unimplemented(
        "rate_control_attributes: ICodecAPI mapping not yet written, see PLAN.md step 4".into(),
    ))
}
