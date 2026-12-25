//! # ferrous-mf-encode
//!
//! A Media Foundation hardware-encoder backend: H.264/HEVC on whatever non-NVENC hardware MFT this
//! machine has (Intel Quick Sync, AMD VCN) — or NVENC's own alternate engine, if MF exposes one —
//! so a single-PC streamer can record or stream without the encode load landing on the gaming GPU's
//! 3D engine. Background: `docs/archive/wip/gpu/ATTRIBUTION.md` measured NVENC's own submission hand-off at
//! ~10-12 % of the 3D engine, independent of this app's pipeline; `docs/archive/wip/gpu/PIPELINE-OPTIONS.md`
//! §3 calls encoding on another engine entirely "the only option that removes the ~6pp rather than
//! halving it." This crate is that option.
//!
//! ## Status (read this before trusting anything else in the crate)
//!
//! **Scaffold only, not yet implemented.** This crate was written without access to a Windows build
//! (no `cargo`/MSVC/Media Foundation runtime in the environment that authored it — see
//! `docs/archive/wip/mf-encode/PLAN.md` for why). What exists:
//!
//! * The public API below (`Config`, `Codec`, `Rate`, `Sink`, `Packet`) is settled: it mirrors
//!   `ferrous_nvenc`'s shapes closely enough that wiring this backend into the engine later should
//!   not need a redesign of either side.
//! * [`probe`] is implemented against the real `MFTEnumEx`/DXGI enumeration APIs (read-only, lower
//!   risk), but still unverified by a compile — see its module doc comment.
//! * [`interop`] — the actual encode path (open session, submit picture, request IDR, stop/flush,
//!   rate-control mapping) — is **stubs that return [`Error::Unimplemented`]**, each naming the
//!   exact MF/COM call sequence it needs. None of it is a best-guess implementation; per the task
//!   brief, a function that cannot be written correctly without hardware to check it against must
//!   say so, not guess.
//!
//! Read `docs/archive/wip/mf-encode/PLAN.md` for the ordered steps to take this from scaffold to working,
//! and the questions (zero-copy support, which adapter actually gets used, quality parity) that can
//! only be answered by running it.
//!
//! ## The adapter/quality trade (req: document this in the crate doc comment)
//!
//! Moving the encode off the gaming GPU is not free:
//!
//! * **Compression efficiency.** `PIPELINE-OPTIONS.md` §3 estimates "1-2 % compression efficiency"
//!   lost versus NVENC at the same bitrate; `ATTRIBUTION.md` has no hardware-MFT numbers yet (there
//!   was none to test against), so the actual SSIM/VMAF delta on this hardware is unmeasured — that
//!   is req: "Quality parity" in the task brief, done once this crate can encode a clip.
//! * **Feature surface.** NVENC's look-ahead/multipass/B-ref knobs (`ferrous_nvenc::Config`) do not
//!   map one-to-one onto a consumer iGPU encoder MFT's `ICodecAPI` properties; some hardware MFTs
//!   support CBR and a quality mode but not all four `Rate` variants. [`interop::rate_control_attributes`]
//!   must report an error for an unsupported mode, never silently substitute one (req #3: "document
//!   the mapping and the quality implications honestly").
//! * **A second encoder backend to maintain**: every quirk `ferrous-nvenc` already worked around
//!   (session sharing, static-frame repeats, device loss) potentially recurs here, on different
//!   silicon, and this crate starts from zero on all of it.
//! * **The upside is not partial.** Unlike async submission or the encoder-profile knobs
//!   (`PIPELINE-OPTIONS.md` §1-2, a few percentage points each), moving the encode to another engine
//!   removes NVENC's ~10-12 % 3D cost from the gaming GPU entirely — the expected outcome in the
//!   task brief's own test plan is "~0 %" on that adapter.

#[cfg(windows)]
pub mod interop;
pub mod probe;

mod error;
pub use error::{Error, ErrorClass, Result};

/// A codec this crate knows how to ask a hardware MFT for. AV1 is left out for now: consumer
/// hardware AV1 encoder MFTs are newer and less uniformly available than H.264/HEVC (req #1 asks
/// for H.264 "and HEVC if present", not AV1).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Codec {
    H264,
    Hevc,
}

/// How the encoder should spend its bits. Same shape as `ferrous_nvenc::Rate` (req: "mirrors what
/// the engine expects of an encoder"); which variants a given hardware MFT actually implements is
/// answered by [`interop::rate_control_attributes`], not assumed here.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Rate {
    /// Constant bitrate (streaming), kbps.
    Cbr(u32),
    /// Variable bitrate around a target, kbps.
    Vbr(u32),
    /// Constant quality, 1-100 (semantics are this MFT's own; unlike NVENC's CQ this is not assumed
    /// to be a QP-like scale — see the crate doc comment's "feature surface" note).
    Quality(u8),
}

/// Encoder configuration. Deliberately close to `ferrous_nvenc::Config`'s field set (codec, size,
/// fps, rate control, GOP, preset) so the engine's two backends can be built the same way, per the
/// task brief's API requirement.
#[derive(Clone, Debug, PartialEq)]
pub struct Config {
    pub codec: Codec,
    /// Canvas size the compositor draws at.
    pub input: (u32, u32),
    /// Encoded size; the MFT scales when it differs from `input`.
    pub output: (u32, u32),
    pub fps: u32,
    pub rate: Rate,
    /// 0-100, this MFT's own preset/quality-speed scale (not NVENC's p1-p7); documented per-MFT
    /// once one has been opened and its `ICodecAPI` properties read.
    pub preset: u8,
    pub keyframe_interval_frames: u32,
    /// Which DXGI adapter to encode on, by LUID (`probe::Adapter::luid`). `None` means "let
    /// `probe::Report::preferred_adapter` choose" (prefer non-NVIDIA, non-software).
    pub adapter_luid: Option<i64>,
}

/// Where compressed frames go, matching `ferrous_nvenc::Sink`'s shape. Returning `false` stops the
/// encoder.
pub type Sink = Box<dyn FnMut(Packet<'_>) -> bool + Send>;

/// One compressed frame, in decode order. Same field set as `ferrous_nvenc::Packet`.
#[derive(Clone, Copy, Debug)]
pub struct Packet<'a> {
    pub data: &'a [u8],
    /// Display position, in frames from the first.
    pub pts: u64,
    /// Decode position, in frames (may start negative with B-frames); never after `pts`.
    pub dts: i64,
    pub keyframe: bool,
}

/// Converts a frame-indexed PTS (this crate's and `ferrous_nvenc::Packet`'s unit) to Media
/// Foundation's 100-nanosecond units (`IMFSample::SetSampleTime`'s unit), at `fps`.
///
/// Pure and hardware-independent, so it is tested without a Windows box (req #43: "unit tests for
/// ... the packet/timestamp model"); [`interop::MftSession::submit_picture`] will call this once
/// written.
pub fn pts_frames_to_100ns(pts_frames: u64, fps: u32) -> i64 {
    const HNS_PER_SEC: u64 = 10_000_000;
    (pts_frames.saturating_mul(HNS_PER_SEC) / fps.max(1) as u64) as i64
}

/// The engine-facing handle: configure, submit pictures, request a keyframe, stop. Thin wrapper
/// over [`interop::MftSession`] (Windows-only; every method here currently returns
/// [`Error::Unimplemented`] via that session — see the crate doc comment's Status section).
#[cfg(windows)]
pub struct Encoder {
    session: interop::MftSession,
    /// Kept for the submit path (`interop::MftSession::submit_picture`). The stub returns
    /// `Unimplemented` before a packet can reach it, so the field is intentionally unread today.
    #[allow(dead_code)]
    sink: Sink,
}

#[cfg(windows)]
impl Encoder {
    /// Opens the backend for `config`, delivering compressed packets to `sink`.
    pub fn open(config: Config, sink: Sink) -> Result<Self> {
        let session = interop::MftSession::open(config)?;
        Ok(Self { session, sink })
    }

    /// Submits one picture at frame-indexed `pts`. `interop::MftSession::submit_picture` drains any
    /// packets the MFT has ready and this calls `self.sink` for each (once written; currently
    /// unimplemented).
    pub fn submit_picture(&mut self, picture: interop::PictureInput<'_>, pts: u64) -> Result<()> {
        self.session.submit_picture(picture, pts)
    }

    pub fn request_idr(&mut self) -> Result<()> {
        self.session.request_idr()
    }

    /// Flushes and stops. Bounded (req #40: "a clean stop that does not hang"), once written.
    pub fn stop(&mut self) -> Result<()> {
        self.session.stop_flush()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pts_conversion_matches_frame_duration_at_common_rates() {
        // One frame at 60 fps is exactly 10_000_000 / 60 = 166_666.67 hns; truncated, not rounded,
        // matching how MF's own 100-ns duration fields are usually derived (floor, so a sequence of
        // per-frame durations never overruns the nominal frame rate's total).
        assert_eq!(pts_frames_to_100ns(1, 60), 166_666);
        assert_eq!(pts_frames_to_100ns(60, 60), 10_000_000); // exactly one second
        assert_eq!(pts_frames_to_100ns(0, 60), 0);
        // 30 fps: one second (30 frames) is exactly 10_000_000 hns, no truncation error accumulates
        // at whole seconds.
        assert_eq!(pts_frames_to_100ns(30, 30), 10_000_000);
        assert_eq!(pts_frames_to_100ns(300, 30), 100_000_000); // ten seconds
    }

    #[test]
    fn pts_conversion_never_divides_by_zero_fps() {
        // A misconfigured `fps: 0` must not panic the encode loop; treated as 1 fps rather than
        // silently producing a huge/garbage timestamp from a divide-by-zero.
        assert_eq!(pts_frames_to_100ns(5, 0), 50_000_000);
    }

    #[test]
    fn config_mirrors_the_nvenc_field_set() {
        // Compiles iff Config has the documented fields with the documented shapes; this is a
        // deliberate "does the API shape match what was promised" check, not behavior.
        let _ = Config {
            codec: Codec::Hevc,
            input: (1920, 1080),
            output: (1920, 1080),
            fps: 60,
            rate: Rate::Cbr(6000),
            preset: 50,
            keyframe_interval_frames: 120,
            adapter_luid: None,
        };
    }
}
