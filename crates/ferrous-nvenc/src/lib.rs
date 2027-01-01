//! In-process NVENC (NVIDIA's hardware encoder), driven straight from the compositor's Direct3D 12
//! device, the way OBS does it: the finished picture is encoded where it already is, on the GPU,
//! instead of being copied to system memory and piped to an FFmpeg process. FFmpeg then only gets
//! the small compressed stream to put in a file or send to a server.
//!
//! `nvEncodeAPI64.dll` comes with the NVIDIA driver and is loaded at run time, so Ferrous starts
//! normally on PCs without it and keeps using the FFmpeg path there.
//!
//! ## Target profiles (latency vs quality)
//!
//! [`Config`] carries the knobs, but the target decides how to set them. Build the config as usual
//! and then apply exactly one profile:
//!
//! ```text
//! let config = match &cfg.target {
//!     Target::File { .. } => config.recording_defaults(),   // look-ahead + multipass, quality first
//!     Target::Stream { .. } => config.live_defaults(),      // no look-ahead, no multipass
//!     Target::Replay { segment_secs, .. } => config.replay_defaults_for_segment(*segment_secs),
//! };
//! ```
//!
//! The same three choices behind one type, so a caller cannot forget one:
//!
//! ```text
//! let config = config.with_profile(profile, segment_secs);
//! ```
//!
//! [`TargetProfile`] is that one place: the engine builds the stream parameters, then calls
//! [`Config::with_profile`] for the output's target. This replaces the inline
//! (`lookahead: !live && …`, `multipass: !live`, `b_ref: matches!(target, File)`) expressions
//! `ferrous-engine::zero_copy_config` used to spell out, and clamps the replay GOP to the segment.
//! Live and recording stay byte-for-byte what they were; replay moves to the live-ish profile with
//! a short GOP, as the brief asks.
//!
//! The encoder logs the chosen identity **once per session** when its first packet is collected:
//! profile, settings, first-packet latency, session hash and conversion-group id
//! (`Config::session_settings`, [`Config::profile_label`]). Nothing is logged per frame.

/// Sharing one session between outputs: config hash and bounded packet fan-out (platform-neutral).
mod capture_clock;
#[cfg(windows)]
pub mod encoder;
#[cfg(windows)]
pub mod fabric;
#[cfg(windows)]
pub mod priority;
#[cfg(windows)]
pub mod session;
#[cfg(windows)]
pub mod settle;
pub mod share;
pub mod sys;

use std::ffi::c_void;
use std::fmt;
use std::ptr;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::time::Duration;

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
/// NVENC GUID for H.264.
pub const CODEC_H264: GUID = guid(
    0x6bc82762,
    0x4e63,
    0x4ca4,
    [0xaa, 0x85, 0x1e, 0x50, 0xf3, 0x21, 0xf6, 0xbf],
);
/// NVENC GUID for HEVC.
pub const CODEC_HEVC: GUID = guid(
    0x790cdc88,
    0x4522,
    0x4d7b,
    [0x94, 0x25, 0xbd, 0xa9, 0x97, 0x5f, 0x76, 0x03],
);
/// NVENC GUID for AV1.
pub const CODEC_AV1: GUID = guid(
    0x0a352289,
    0x0aa7,
    0x4759,
    [0x86, 0x2d, 0x5d, 0x15, 0xcd, 0x16, 0xd2, 0x54],
);

/// `NV_ENC_H264_PROFILE_HIGH_GUID`. Set explicitly rather than left to NVENC's unset default, which
/// varies by driver (measured: High on this one). High is what the FFmpeg path asks for
/// (`-profile:v high`, see ferrous-encode args), and NVIDIA cites up to 16 % BD-rate savings vs Main.
pub const PROFILE_H264_HIGH: GUID = guid(
    0xe7cbc309,
    0x4f7a,
    0x4b89,
    [0xaf, 0x2a, 0xd5, 0x37, 0xc9, 0x2b, 0xe3, 0x10],
);

fn same(a: &GUID, b: &GUID) -> bool {
    a.Data1 == b.Data1 && a.Data2 == b.Data2 && a.Data3 == b.Data3 && a.Data4 == b.Data4
}

/// Codec an NVENC session encodes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Codec {
    H264,
    Hevc,
    Av1,
}

impl Codec {
    /// NVENC GUID for this codec.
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

/// NVENC session configuration: codec, sizes, frame rate and rate control.
#[derive(Clone, Debug, PartialEq)]
pub struct Config {
    pub codec: Codec,
    /// Canvas size (what the compositor draws).
    pub input: (u32, u32),
    /// Encoded size (even); the video processor scales when it differs.
    pub output: (u32, u32),
    pub fps: u32,
    pub rate: Rate,
    /// NVENC preset 1–7 (p1 fastest, p7 best). Values outside that range are clamped to it.
    pub preset: u8,
    pub keyframe_interval_frames: u32,
    /// Look ahead (better bit distribution, more latency): recordings yes, live links no.
    ///
    /// This only enables it; the depth comes from [`Config::lookahead_depth`]. It used to be a fixed
    /// 20 frames for recordings; it is 8 now, because 20 frames of reorder delay costs more latency
    /// than it buys quality on the presets Ferrous uses. Live streams keep this `false` and get a
    /// depth of 0. Set `FERROUS_NVENC_LOOKAHEAD` to override the depth (0 disables look-ahead)
    /// without changing any caller; the field stays a `bool` so existing `Config` literals (the
    /// engine builds one) keep compiling.
    pub lookahead: bool,
    /// Quarter-resolution first pass.
    pub multipass: bool,
    /// B-frames between reference frames (H.264/HEVC; AV1 ignores it). More efficient, one frame
    /// more latency each.
    pub bframes: u32,
    /// B-frames used as references (HEVC with two or more B-frames, on GPUs that support it): better
    /// quality for the same size. Only recordings ask for it; live streams keep it off for now.
    pub b_ref: bool,
}

impl Config {
    /// Look-ahead depth used when [`Config::lookahead`] is on and no override is set.
    pub const DEFAULT_LOOKAHEAD: u32 = 8;
    /// NVENC's documented upper bound for `rcParams.lookaheadDepth`.
    pub const MAX_LOOKAHEAD: u32 = 32;

    /// [`Config::recording_defaults`] turns look-ahead on.
    pub const RECORDING_LOOKAHEAD: bool = true;
    /// [`Config::live_defaults`] and [`Config::replay_defaults`] turn look-ahead off.
    pub const LIVE_LOOKAHEAD: bool = false;
    /// [`Config::recording_defaults`] asks for the quarter-resolution first pass.
    pub const RECORDING_MULTIPASS: bool = true;
    /// [`Config::live_defaults`] and [`Config::replay_defaults`] skip the first pass.
    pub const LIVE_MULTIPASS: bool = false;
    /// Default replay GOP, in seconds. A replay buffer cuts on keyframes, so its GOP must be short;
    /// the live path's two-second cadence is already short, while a recording may use a longer one.
    pub const REPLAY_GOP_SECS: u32 = 2;

    /// The quality-first profile for a recording: look-ahead on (depth
    /// [`Config::DEFAULT_LOOKAHEAD`] unless `FERROUS_NVENC_LOOKAHEAD` overrides it), multipass on,
    /// and B-frames as references on. Everything else (codec, size, rate, preset, GOP, B-frame
    /// count) is kept from `self`.
    ///
    /// This is the profile `ferrous-engine::zero_copy_config` should apply for `Target::File`.
    /// Applying it cannot change live behaviour: a live output must use [`Config::live_defaults`].
    ///
    /// # Example
    /// ```
    /// # use ferrous_nvenc::{Codec, Config, Rate};
    /// let config = Config {
    ///     codec: Codec::Hevc,
    ///     input: (1920, 1080),
    ///     output: (1920, 1080),
    ///     fps: 60,
    ///     rate: Rate::Quality(20),
    ///     preset: 5,
    ///     keyframe_interval_frames: 120,
    ///     lookahead: false,
    ///     multipass: false,
    ///     bframes: 2,
    ///     b_ref: false,
    /// }
    /// .recording_defaults();
    /// assert!(config.lookahead && config.multipass);
    /// ```
    #[must_use]
    pub fn recording_defaults(mut self) -> Self {
        self.lookahead = Self::RECORDING_LOOKAHEAD;
        self.multipass = Self::RECORDING_MULTIPASS;
        self.b_ref = true;
        self
    }

    /// The latency-first profile for a live stream: no look-ahead, no multipass and no B-frames as
    /// references. B-frame *count* is kept from `self` (some live targets ask for it), but every
    /// knob that adds frames of delay is off.
    ///
    /// This is the profile `ferrous-engine::zero_copy_config` should apply for `Target::Stream`.
    /// `FERROUS_NVENC_LOOKAHEAD` is intentionally ignored while look-ahead is off, so a recording
    /// override cannot add latency to a live output.
    #[must_use]
    pub fn live_defaults(mut self) -> Self {
        self.lookahead = Self::LIVE_LOOKAHEAD;
        self.multipass = Self::LIVE_MULTIPASS;
        self.b_ref = false;
        self
    }

    /// The replay profile: the live choices (no look-ahead, no multipass, no B-frames as
    /// references) plus a GOP shortened to at most [`Config::REPLAY_GOP_SECS`] seconds. A replay
    /// buffer cuts on keyframes, so it needs a keyframe at every segment boundary.
    ///
    /// The GOP is only ever shortened, never lengthened: a caller that already asked for a shorter
    /// interval keeps it. For a configured segment length use
    /// [`Config::replay_defaults_for_segment`]; this is the profile for
    /// `ferrous-engine::zero_copy_config`'s `Target::Replay` when no segment length is at hand.
    #[must_use]
    pub fn replay_defaults(self) -> Self {
        let fps = self.fps.max(1);
        self.replay_with_gop(fps.saturating_mul(Self::REPLAY_GOP_SECS))
    }

    /// [`Config::replay_defaults`] for a replay segment of `segment_secs` seconds: the GOP is also
    /// capped at the segment length so the buffer can start each segment on a keyframe.
    ///
    /// This is the profile `ferrous-engine::zero_copy_config` should apply for `Target::Replay`,
    /// passing its `segment_secs`.
    #[must_use]
    pub fn replay_defaults_for_segment(self, segment_secs: u32) -> Self {
        let fps = self.fps.max(1);
        let segment_frames = fps.saturating_mul(segment_secs.max(1));
        self.replay_with_gop(segment_frames)
    }

    fn replay_with_gop(mut self, gop_frames: u32) -> Self {
        self.lookahead = Self::LIVE_LOOKAHEAD;
        self.multipass = Self::LIVE_MULTIPASS;
        self.b_ref = false;
        self.keyframe_interval_frames = self.keyframe_interval_frames.min(gop_frames).max(1);
        self
    }

    /// B-frames NVENC will actually use. AV1 ignores the setting.
    pub fn effective_bframes(&self) -> u32 {
        if self.codec == Codec::Av1 {
            0
        } else {
            self.bframes.min(4)
        }
    }

    /// Effective look-ahead depth: 0 when disabled, otherwise `FERROUS_NVENC_LOOKAHEAD` if it parses
    /// (0 disables), else [`Config::DEFAULT_LOOKAHEAD`]. Clamped to NVENC's limit and to
    /// `31 - B-frames`, the range the driver documents for `lookaheadDepth`.
    pub fn lookahead_depth(&self) -> u32 {
        let env = std::env::var("FERROUS_NVENC_LOOKAHEAD").ok();
        self.lookahead_depth_with(env.as_deref())
    }

    /// [`Config::lookahead_depth`] with the environment override supplied, for tests.
    fn lookahead_depth_with(&self, env: Option<&str>) -> u32 {
        if !self.lookahead {
            return 0;
        }
        let depth = match env {
            Some(v) => v.trim().parse::<u32>().unwrap_or(Self::DEFAULT_LOOKAHEAD),
            None => Self::DEFAULT_LOOKAHEAD,
        };
        depth
            .min(Self::MAX_LOOKAHEAD)
            .min(31u32.saturating_sub(self.effective_bframes()))
    }

    /// Number of NV12 textures an output's ring holds: B-frames + look-ahead + 2, floored at
    /// `MIN_INPUT_POOL` (3).
    ///
    /// The two constants are not slack: one texture is the picture being submitted (mapped for
    /// `nvEncEncodePicture`) and one is the oldest picture whose bitstream is still being collected
    /// (its input stays mapped until then). The B-frame term covers the reorder queue and the
    /// look-ahead term covers the frames the rate controller holds before it can emit the first
    /// packet. See `input_pool_size_for` for the formula itself.
    pub fn input_pool_size(&self) -> usize {
        input_pool_size_for(self.lookahead_depth(), self.effective_bframes())
    }

    /// The latency knobs this configuration actually uses, including the `FERROUS_NVENC_LOOKAHEAD`
    /// override and the pool size it implies. This is the same set of values the encoder passes to
    /// NVENC; it is part of the once-per-session line the encoder logs when its first packet
    /// arrives (see `Config::session_settings`).
    pub fn latency_settings(&self) -> LatencySettings {
        let env = std::env::var("FERROUS_NVENC_LOOKAHEAD").ok();
        self.latency_settings_with(env.as_deref())
    }

    /// [`Config::latency_settings`] with the environment override supplied, for tests.
    fn latency_settings_with(&self, env: Option<&str>) -> LatencySettings {
        let lookahead = self.lookahead_depth_with(env);
        let bframes = self.effective_bframes();
        LatencySettings {
            lookahead,
            bframes,
            multipass: self.multipass,
            pool: input_pool_size_for(lookahead, bframes),
        }
    }

    /// Apply exactly one target profile to a config built from the stream parameters.
    ///
    /// The profile sets look-ahead, multipass and B-frame references (and, for
    /// [`TargetProfile::Replay`], caps the GOP at `segment_secs`); every stream parameter is kept.
    /// This is the method `ferrous-engine::zero_copy_config` calls at the one place encoders are
    /// constructed.
    #[must_use]
    pub fn with_profile(self, profile: TargetProfile, segment_secs: u32) -> Self {
        match profile {
            TargetProfile::Record => self.recording_defaults(),
            TargetProfile::Live => self.live_defaults(),
            TargetProfile::Replay => self.replay_defaults_for_segment(segment_secs.max(1)),
        }
    }

    /// The profile this configuration implements, for the once-per-session log line: `record` when
    /// every quality-first knob is on, `live` when every latency-first knob is off, `custom`
    /// otherwise.
    ///
    /// [Replay](TargetProfile::Replay) applies the live knobs with a shorter GOP, so it reports
    /// `live` here; the GOP is part of `Config::session_settings` and makes the replay cadence
    /// visible. A hand-built config that mixes the knobs is honestly reported as `custom`.
    pub fn profile_label(&self) -> &'static str {
        if self.lookahead && self.multipass && self.b_ref {
            TargetProfile::Record.name()
        } else if !self.lookahead && !self.multipass && !self.b_ref {
            TargetProfile::Live.name()
        } else {
            "custom"
        }
    }

    /// `Config::session_settings` with the environment override supplied, for tests.
    ///
    /// This is the *requested* line (no GPU, so no driver limits); the session itself logs the
    /// [`AppliedConfig`] built with them, which is the same strings plus any cap the driver applied.
    #[cfg(test)]
    fn session_settings_with(&self, env: Option<&str>) -> String {
        AppliedConfig::from_config(
            self,
            self.lookahead_depth_with(env) as u16,
            self.effective_bframes(),
            self.multipass,
            DriverLimits::UNKNOWN,
            tuning_name(),
        )
        .describe()
    }
}

/// One rate-control mode as NVENC receives it, with the exact values the product sets (E11).
///
/// The units are NVENC's: bits per second for the rates, bits for the VBV buffer. `Quality` and
/// `Cqp` set no bitrate at all (NVENC's own semantics), which is why they carry only the quantiser.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AppliedRate {
    /// Constant bitrate: average = max = VBV = initial delay, i.e. one second of bits.
    Cbr {
        average_bps: u32,
        max_bps: u32,
        vbv_bits: u32,
        initial_bits: u32,
    },
    /// Variable bitrate: a target average, 1.5x peak and a 2 s VBV.
    Vbr {
        average_bps: u32,
        max_bps: u32,
        vbv_bits: u32,
    },
    /// NVENC's constant-quality mode (VBR with a target quality and no bitrate): 1-51, lower is
    /// better. This is FFmpeg's `-rc vbr -cq N -b:v 0`.
    Quality { cq: u8 },
    /// Constant quantiser for every frame type.
    Cqp { qp: u8 },
}

/// What can lower a [`Config`] at the driver: the GPU's maximum B-frames and whether it supports
/// look-ahead. `UNKNOWN` applies nothing, which is what a line built without a session uses.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DriverLimits {
    /// `NV_ENC_CAPS_NUM_MAX_BFRAMES` when it could be read.
    pub max_bframes: Option<u32>,
    /// `NV_ENC_CAPS_SUPPORT_LOOKAHEAD`; `true` when it could not be read (do not disable silently).
    pub lookahead: bool,
    /// `NV_ENC_CAPS_SUPPORT_10BIT_ENCODE` answered yes. `false` when it could not be read or
    /// answered no: the AV1 10-bit request is only made where the driver confirms it, because an
    /// unsupported request fails initialise rather than degrading quietly.
    pub ten_bit_encode: bool,
}

impl DriverLimits {
    /// No limits known: the configuration as requested.
    pub const UNKNOWN: Self = Self {
        max_bframes: None,
        lookahead: true,
        ten_bit_encode: false,
    };
}

/// The exact values one session hands NVENC, after every clamp the product applies (E11).
///
/// Built once, on the encoder thread, from the [`Config`] the output asked for plus the driver's
/// limits; [`Session::initialize`](crate::encoder) fills the `NV_ENC_CONFIG`/`NV_ENC_INITIALIZE_PARAMS`
/// from this struct rather than recomputing, so "what we log" and "what NVENC gets" cannot drift.
/// The fields are the five a user can set (rate control, bitrate/quality, preset, keyframe interval,
/// B-frames) plus the profile knobs.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AppliedConfig {
    pub codec: Codec,
    pub preset: u8,
    /// Encoded size (even); the input size is the canvas, scaled by the video processor.
    pub output: (u32, u32),
    pub fps: u32,
    pub rate: AppliedRate,
    /// `gopLength` and `idrPeriod`, in frames.
    pub gop_frames: u32,
    /// `frameIntervalP - 1`: the B-frames NVENC actually gets.
    pub bframes: u32,
    /// What was asked for when the driver's limit lowered it.
    pub bframes_limited_from: Option<u32>,
    pub lookahead: u16,
    /// The caller asked for look-ahead but this GPU does not support it.
    pub lookahead_limited_off: bool,
    pub multipass: bool,
    /// `hq`, `lowlatency` or `ultralowlatency`, as sent in `tuningInfo`.
    pub tuning: &'static str,
    pub b_ref: bool,
    /// H.264 only: `profileGUID` is set to High. NVENC's unset default varies by driver (measured:
    /// High here); setting it makes the bitstream deterministic, and High is what the FFmpeg path
    /// asks for (`-profile:v high`).
    pub h264_high_profile: bool,
    /// AV1 only: 10-bit internal precision (`outputBitDepth = 10`, `inputBitDepth = 8`) for the
    /// 8-bit NV12 input, when the driver confirms 10-bit encode. Less banding, better compression.
    pub av1_10bit_internal: bool,
}

impl AppliedConfig {
    /// Applies every product clamp in one place.
    ///
    /// `bframes` is what the caller asked for after the product's own cap (see
    /// [`Config::effective_bframes`]); `limits` is what the driver reported. `multipass` and
    /// `tuning` are passed resolved because both have measurement overrides in the encoder.
    pub fn from_config(
        config: &Config,
        lookahead: u16,
        bframes: u32,
        multipass: bool,
        limits: DriverLimits,
        tuning: &'static str,
    ) -> Self {
        let rate = match config.rate {
            Rate::Cbr(kbps) => {
                // One second of bits for both the peak and the VBV; NVENC takes bps.
                let bps = kbps.max(1).saturating_mul(1000);
                AppliedRate::Cbr {
                    average_bps: bps,
                    max_bps: bps,
                    vbv_bits: bps,
                    initial_bits: bps,
                }
            }
            Rate::Vbr(kbps) => {
                let bps = kbps.max(1).saturating_mul(1000);
                AppliedRate::Vbr {
                    average_bps: bps,
                    max_bps: bps.saturating_mul(3) / 2,
                    vbv_bits: bps.saturating_mul(2),
                }
            }
            // NVENC's CQ is 1-51 (0 means "no target"); the UI allows 0-63, so both ends are
            // clamped here, exactly as the FFmpeg path clamps `-cq`/`-qp`.
            Rate::Quality(q) => AppliedRate::Quality { cq: q.clamp(1, 51) },
            Rate::Cqp(q) => AppliedRate::Cqp { qp: q.min(51) },
        };
        let requested = bframes;
        let bframes = limits
            .max_bframes
            .map_or(requested, |max| requested.min(max));
        let requested_lookahead = lookahead;
        let lookahead = if limits.lookahead { lookahead } else { 0 };
        Self {
            codec: config.codec,
            // The preset NVENC actually gets: out-of-range requests are clamped to 1–7 here and at
            // the GUID lookup (encoder.rs), so the logged line and the driver can't disagree.
            preset: config.preset.clamp(1, 7),
            output: config.output,
            fps: config.fps.max(1),
            rate,
            gop_frames: config.keyframe_interval_frames.max(1),
            bframes,
            bframes_limited_from: (bframes != requested).then_some(requested),
            lookahead,
            lookahead_limited_off: requested_lookahead > 0 && lookahead == 0,
            multipass,
            tuning,
            b_ref: config.b_ref,
            // The profile and bit depth are codec-specific: High only exists for H.264, and the
            // 10-bit request only for AV1 and only where the driver confirmed it.
            h264_high_profile: config.codec == Codec::H264,
            av1_10bit_internal: config.codec == Codec::Av1 && limits.ten_bit_encode,
        }
    }

    /// The keyframe spacing the encoder will produce, in seconds.
    pub fn gop_seconds(&self) -> f64 {
        f64::from(self.gop_frames) / f64::from(self.fps.max(1))
    }

    /// The NV12 pool this session needs, from its *applied* look-ahead and B-frames.
    pub fn pool(&self) -> usize {
        input_pool_size_for(u32::from(self.lookahead), self.bframes)
    }

    /// The line the session logs: rate control, preset, keyframe cadence, B-frames and the latency
    /// knobs, every value the one NVENC receives.
    pub fn describe(&self) -> String {
        let rate = match self.rate {
            AppliedRate::Cbr {
                average_bps,
                max_bps,
                vbv_bits,
                initial_bits,
            } => format!(
                "CBR {} kbps (max {}, vbv {:.1} s, initial {:.2} s)",
                average_bps / 1000,
                max_bps / 1000,
                f64::from(vbv_bits) / f64::from(average_bps.max(1)),
                f64::from(initial_bits) / f64::from(average_bps.max(1))
            ),
            AppliedRate::Vbr {
                average_bps,
                max_bps,
                vbv_bits,
            } => format!(
                "VBR {} kbps (max {}, vbv {:.1} s)",
                average_bps / 1000,
                max_bps / 1000,
                f64::from(vbv_bits) / f64::from(average_bps.max(1))
            ),
            AppliedRate::Quality { cq } => format!("CQ {cq}"),
            AppliedRate::Cqp { qp } => format!("QP {qp}"),
        };
        let capped = match self.bframes_limited_from {
            Some(requested) => format!(" (asked {requested}, driver max {})", self.bframes),
            None => String::new(),
        };
        // The picture-affecting settings that are not a number the user set: the H.264 profile and
        // the AV1 internal bit depth. Shown so the session line says what the bitstream signals.
        let profile_note: &str = match self.codec {
            Codec::H264 if self.h264_high_profile => ", High profile",
            Codec::Av1 if self.av1_10bit_internal => ", 10-bit internal precision",
            _ => "",
        };
        format!(
            "{rate}, p{}{profile_note}, keyframe {} frames = {:.2} s at {} fps, B-frames {}{capped}, \
             look-ahead {} frame(s){}, multipass {}, {} tuning, {}-texture NV12 pool",
            self.preset,
            self.gop_frames,
            self.gop_seconds(),
            self.fps,
            self.bframes,
            self.lookahead,
            if self.lookahead_limited_off {
                " (this GPU has none)"
            } else {
                ""
            },
            if self.multipass { "on" } else { "off" },
            self.tuning,
            self.pool()
        )
    }
}

/// The `tuningInfo` this process uses: `hq` unless `FERROUS_NVENC_TUNING` selects one of the latency
/// tunings for a measurement. Part of [`AppliedConfig`] because it is a value NVENC receives.
pub(crate) fn tuning_name() -> &'static str {
    match std::env::var("FERROUS_NVENC_TUNING").as_deref() {
        Ok("lowlatency") => "lowlatency",
        Ok("ultralowlatency") => "ultralowlatency",
        _ => "hq",
    }
}

/// The target an encoder [`Config`] is built for: what chooses its latency/quality knobs.
///
/// Build the stream parameters as usual (codec, input/output size, frame rate, rate control,
/// preset, quality, B-frame count, GOP) and then apply exactly one profile:
///
/// * [`TargetProfile::Record`] — quality first: look-ahead, multipass and B-frames as references.
/// * [`TargetProfile::Live`] — latency first: no look-ahead, no multipass, no B-frames as
///   references.
/// * [`TargetProfile::Replay`] — the live profile with the GOP capped at the replay segment, so the
///   rolling buffer can start every segment on a keyframe.
///
/// The profile only sets those knobs; every stream parameter is kept. Two configs with the same
/// stream parameters but different profiles therefore remain different sessions
/// ([`ConfigHash`](crate::share::ConfigHash) hashes the knobs), which is what lets a stream and a
/// recording encode at their documented settings while sharing one NV12 conversion ring (B1).
///
/// `ferrous-engine`'s `zero_copy_config` is the one place encoders are constructed, and applies
/// exactly one of these per output.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TargetProfile {
    /// A file/replay-quality recording: look-ahead, multipass, B-frames as references.
    Record,
    /// A live stream: no knob that adds frames of delay.
    Live,
    /// A replay buffer: the live knobs plus a GOP capped at the segment length.
    Replay,
}

impl TargetProfile {
    /// The profile an unrecognised name gets.
    ///
    /// The fallback is [`TargetProfile::Live`] on purpose: a name this build does not understand
    /// must never add frames of latency or a bigger input pool, so a typo or a setting written by a
    /// newer version stays latency-first rather than silently becoming a quality-first recording.
    pub const FALLBACK: Self = Self::Live;

    /// The name used in settings, logs and [`TargetProfile::from_name`].
    pub const fn name(self) -> &'static str {
        match self {
            Self::Record => "record",
            Self::Live => "live",
            Self::Replay => "replay",
        }
    }

    /// A profile from a settings/CLI name (`record`/`recording`/`file`, `live`/`stream`,
    /// `replay`/`buffer`, case-insensitive). An unknown or empty name is
    /// [`TargetProfile::FALLBACK`], never an error: an output must still encode.
    pub fn from_name(name: &str) -> Self {
        match name.trim().to_ascii_lowercase().as_str() {
            "record" | "recording" | "file" => Self::Record,
            "live" | "stream" | "streaming" => Self::Live,
            "replay" | "buffer" => Self::Replay,
            _ => Self::FALLBACK,
        }
    }
}

/// A snapshot of the latency/quality trade-off in effect for one [`Config`].
///
/// [`LatencySettings`] is the latency part of the encoder's once-per-session line:
/// look-ahead depth, B-frames, multipass and the NV12 input pool size, so a log shows why an output
/// has the latency it has. `Config::session_settings` adds the rate control, preset and GOP.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LatencySettings {
    /// Effective look-ahead depth in frames; 0 means off.
    pub lookahead: u32,
    /// Effective B-frames (AV1 always reports 0).
    pub bframes: u32,
    /// Whether the quarter-resolution first pass is on.
    pub multipass: bool,
    /// NV12 input (and bitstream) pool size this implies.
    pub pool: usize,
}

impl fmt::Display for LatencySettings {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "look-ahead {} frame(s), B-frames {}, multipass {}, {}-texture NV12 pool",
            self.lookahead,
            self.bframes,
            if self.multipass { "on" } else { "off" },
            self.pool
        )
    }
}

/// The smallest NV12 input ring this module opens (F2).
///
/// Depth 2 has no recovery path for a single publication no session acquires: one slot is pinned by
/// the session's last picture (its cursor stays there for repeats) and the other by the orphan
/// (`value` ahead of the cursor is never claimable), leaving the converter nothing to write into.
/// The cost is one extra 1080p NV12 texture (~3.1 MB). This is defence in depth: the root fix is
/// that a frame no live session accepted is discarded before conversion, never published (see
/// [`crate::fabric::Conversions::discard`]).
pub(crate) const MIN_INPUT_POOL: usize = 3;

/// Smoothing weight of [`Stats`]' encode-submission average: ~10 pictures to converge, the same
/// constant the engine uses for the render-time EMA. One float multiply-add per picture.
const ENCODE_EMA: f32 = 0.1;

/// The input pool formula, separable from [`Config`] so it can be tested without an environment.
pub(crate) const fn input_pool_size_for(lookahead: u32, bframes: u32) -> usize {
    let pool = bframes as usize + lookahead as usize + 2;
    // The Balanced/live profiles (`live_defaults`, AV1) would otherwise be 2; see MIN_INPUT_POOL.
    if pool < MIN_INPUT_POOL {
        MIN_INPUT_POOL
    } else {
        pool
    }
}

/// The depth a shared ring must have for the sessions that are open on it: the **largest** pool any
/// of them asked for, floored at `MIN_INPUT_POOL` (E9).
///
/// Not the sum: sessions share the slots, and the claim rule lets any session encode from any slot
/// that no submission reads and every cursor has passed, so one session's in-flight pictures never
/// have to be *additional* slots while another session is deep — the deepest pipeline is the
/// requirement. When the deepest session leaves, the ring can therefore go back to the next one.
pub(crate) fn desired_depth(claims: &[(u64, usize)]) -> usize {
    claims
        .iter()
        .map(|(_, depth)| *depth)
        .max()
        .unwrap_or(0)
        .max(MIN_INPUT_POOL)
}

/// Counters the engine shows and logs.
#[derive(Default)]
pub struct Stats {
    pub frames: AtomicU64,
    pub repeats: AtomicU64,
    /// Ticks a static-link encoder held the last picture instead of encoding it again.
    pub idle: AtomicU64,
    /// Frames the render thread had to leave out because the encoder was behind.
    pub skipped: AtomicU64,
    /// NV12 `CopyResource` calls made to repeat a static picture. Zero since the input and bitstream
    /// rings were split (P1-2); kept so a regression is visible without a PIX trace.
    pub copies: AtomicU64,
    pub bytes: AtomicU64,
    /// The NVENC session is open and may be handed pictures (E5).
    ///
    /// The session opens on the encoder thread, not on the thread that attaches the output: until
    /// this is set the render thread gets "not ready" from [`crate::encoder::GpuEncoder::feed`] instead of a stall,
    /// and the output's start waits for it off the render thread (see `Stats::accepts_frames`).
    pub opened: AtomicBool,
    pub failed: AtomicBool,
    pub error: Mutex<String>,
    /// Per-picture encode submission time, EMA-smoothed (see [`Self::record_encode`]): the bits of
    /// the average plus the sample count that tells "never timed" apart from a real 0 ms.
    encode_ms_bits: AtomicU32,
    encode_samples: AtomicU64,
}

impl Stats {
    /// Records a failure: logs it, stores the message, and marks the session failed.
    pub fn fail(&self, e: impl std::fmt::Display) {
        log::error!("GPU encoder: {e}");
        *self.error.lock() = e.to_string();
        self.failed.store(true, Ordering::Relaxed);
    }

    /// Whether this session may be handed a picture: open, and not failed (E5).
    ///
    /// The render thread asks this before feeding: a session that is still opening refuses the
    /// frame, which the compositor treats exactly like a full queue (the picture is discarded and
    /// the last one repeated), so the canvas never waits for a session to come up.
    pub fn accepts_frames(&self) -> bool {
        self.opened.load(Ordering::Relaxed) && !self.failed.load(Ordering::Relaxed)
    }

    /// Whether the session has opened (it may also have failed since; see [`Self::open_failure`]).
    pub fn is_open(&self) -> bool {
        self.opened.load(Ordering::Relaxed)
    }

    /// Why the session could not open, once it has failed (`None` while it is still starting or
    /// after a clean run). Carries the driver's words, including the session-limit sentence.
    pub fn open_failure(&self) -> Option<String> {
        self.failed
            .load(Ordering::Relaxed)
            .then(|| self.error.lock().clone())
    }

    /// Records one picture's encode submission: from just before `nvEncEncodePicture` to just after
    /// the submission has made room for the next bitstream.
    ///
    /// What the number includes: the driver call itself and, when the bitstream pool was full, the
    /// collection of the oldest in-flight picture — i.e. the moment the driver finished encoding it
    /// and its packet was handed to the output (which may block briefly on the muxer). What it
    /// excludes: the compositor's NV12 conversion fence wait (that is the render path, already
    /// counted as compose/copy work) and FFmpeg's mux/network. Called once per encoded picture from
    /// the session's own worker thread, so it is a single writer; two relaxed loads, one
    /// multiply-add and two relaxed stores.
    pub fn record_encode(&self, took: Duration) {
        let ms = took.as_secs_f32() * 1000.0;
        let samples = self.encode_samples.load(Ordering::Relaxed);
        let previous = f32::from_bits(self.encode_ms_bits.load(Ordering::Relaxed));
        let next = if samples == 0 {
            ms
        } else {
            previous + (ms - previous) * ENCODE_EMA
        };
        self.encode_ms_bits.store(next.to_bits(), Ordering::Relaxed);
        self.encode_samples
            .store(samples.saturating_add(1), Ordering::Relaxed);
    }

    /// Encode submission time in milliseconds, EMA-smoothed, or `None` until a picture was encoded.
    pub fn encode_ms(&self) -> Option<f32> {
        (self.encode_samples.load(Ordering::Relaxed) > 0)
            .then(|| f32::from_bits(self.encode_ms_bits.load(Ordering::Relaxed)))
    }
}

/// Waits until a session's encoder is open, or returns why it failed — for the thread that started
/// an output, never a render thread (E5).
///
/// The encoder thread publishes the gate ([`Stats::opened`]) and any failure through
/// [`Stats::fail`]; this is the only place a start needs to look, so a session that never opens
/// fails the output with its cause (the NVENC session limit, an unsupported GPU, a lost device)
/// instead of leaving a muxer waiting for pictures that cannot come.
pub fn wait_open(stats: &Stats, bound: Duration) -> anyhow::Result<()> {
    let deadline = std::time::Instant::now() + bound;
    loop {
        if let Some(e) = stats.open_failure() {
            return Err(anyhow::anyhow!(e));
        }
        if stats.is_open() {
            return Ok(());
        }
        if std::time::Instant::now() >= deadline {
            return Err(anyhow::anyhow!(
                "the GPU encoder session did not open within {} ms",
                bound.as_millis()
            ));
        }
        std::thread::sleep(Duration::from_millis(2));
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
    /// When the picture was taken (not when its packet was ready).
    pub taken: std::time::Instant,
}

/// The phrase every session-limit failure carries, wherever it came from (this crate or FFmpeg).
///
/// It is part of the message on purpose: the engine decides "do not retry" by looking for it in the
/// `OutputFailure` it already has, and the user sees the same words in the event.
pub const SESSION_LIMIT_MARKER: &str = "NVENC session limit reached";

/// What to tell the user when the GPU's concurrent encode-session limit is in the way.
///
/// Consumer drivers license a small number of concurrent NVENC sessions (8 on current drivers, 2–3
/// on older ones). Every output path — the in-process encoder *and* FFmpeg's NVENC — needs its own,
/// so the fix is to run fewer at once, never to retry.
pub const SESSION_LIMIT_HINT: &str =
    "close another recording or stream (or run one output path) and start again";

/// Whether a failure message is the GPU's concurrent-session limit rather than a lost device.
///
/// Matches both shapes the product can produce: this crate's `open_session_error` (status 10 from
/// `nvEncOpenEncodeSessionEx`) and FFmpeg's, which prints
/// `OpenEncodeSessionEx failed: out of memory (10)` and then exits. The driver reports the limit as
/// out-of-memory, which is why `ferrous_output`'s classifier calls it a *device* failure and the
/// engine would otherwise retry it five times.
pub fn is_session_limit_message(message: &str) -> bool {
    let lower = message.to_ascii_lowercase();
    lower.contains(&SESSION_LIMIT_MARKER.to_ascii_lowercase())
        || lower.contains("openencodesessionex failed")
        // The status text FFmpeg appends; narrow enough not to catch a generic out-of-memory.
        || lower.contains("out of memory (10)")
        || lower.contains("out of sessions")
        || lower.contains("too many concurrent")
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
        // A driver that reports an absurd count must not allocate that much: no real driver lists
        // more than a handful of codecs, so 64 is generous headroom. `list_fn` writes at most `n`.
        let n = n.min(64);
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

    fn config(codec: Codec, lookahead: bool, bframes: u32) -> Config {
        Config {
            codec,
            input: (1920, 1080),
            output: (1920, 1080),
            fps: 60,
            rate: Rate::Vbr(6000),
            preset: 6,
            keyframe_interval_frames: 120,
            lookahead,
            multipass: true,
            bframes,
            b_ref: false,
        }
    }

    #[test]
    fn struct_versions_match_the_header() {
        // NV_ENCODE_API_FUNCTION_LIST_VER for API 13.1.
        assert_eq!(struct_ver(2), NVENCAPI_VERSION | (2 << 16) | 0x7000_0000);
        assert_eq!(NVENCAPI_VERSION, 13 | (1 << 24));
    }

    #[test]
    fn missing_driver_is_an_error_not_a_crash() {
        // Reaching the end of this test is the "not a crash" half: on a machine without the NVIDIA
        // driver the call must return, never panic or abort. The "is an error" half: the Err it
        // returns must carry a message, so the log has something to act on.
        match Api::load() {
            Ok(api) => {
                // A load only succeeds when the driver is at least as new as the API this crate uses.
                assert!(api.driver_version >= (NVENCAPI_MAJOR_VERSION, NVENCAPI_MINOR_VERSION));
            }
            Err(e) => assert!(
                !format!("{e:#}").is_empty(),
                "a failed load must carry a message"
            ),
        }
    }

    #[test]
    fn encode_time_is_none_until_a_picture_is_encoded_then_smoothed() {
        let stats = Stats::default();
        assert_eq!(
            stats.encode_ms(),
            None,
            "no picture encoded yet is not 0 ms"
        );
        stats.record_encode(std::time::Duration::from_micros(800));
        let first = stats.encode_ms().unwrap();
        assert!(
            (first - 0.8).abs() < 0.001,
            "the first sample seeds the EMA: {first}"
        );
        // The next reading moves the average by ENCODE_EMA instead of replacing it.
        stats.record_encode(std::time::Duration::from_micros(1800));
        let after = stats.encode_ms().unwrap();
        assert!((after - 0.9).abs() < 0.0001, "EMA was {after}");
        // A real 0 ms submission is a value, not "no data".
        let zero = Stats::default();
        zero.record_encode(std::time::Duration::ZERO);
        assert_eq!(zero.encode_ms(), Some(0.0));
    }

    #[test]
    fn lookahead_defaults_are_eight_for_recordings_and_zero_for_live() {
        // Recordings ask for look-ahead; they get the new default depth, not the old 20.
        let rec = config(Codec::Hevc, true, 3);
        assert_eq!(rec.lookahead_depth_with(None), Config::DEFAULT_LOOKAHEAD);
        assert_eq!(Config::DEFAULT_LOOKAHEAD, 8);
        // Live streams do not ask for it; no depth and no extra latency.
        assert_eq!(
            config(Codec::Hevc, false, 3).lookahead_depth_with(Some("12")),
            0
        );
    }

    #[test]
    fn lookahead_override_is_honoured_and_clamped() {
        let rec = config(Codec::Hevc, true, 3);
        assert_eq!(rec.lookahead_depth_with(Some("0")), 0);
        assert_eq!(rec.lookahead_depth_with(Some("12")), 12);
        assert_eq!(rec.lookahead_depth_with(Some(" nope ")), 8);
        // 31 - 3 B-frames is the driver's documented maximum.
        assert_eq!(rec.lookahead_depth_with(Some("99")), 28);
        // AV1 has no B-frames to subtract.
        assert_eq!(
            config(Codec::Av1, true, 3).lookahead_depth_with(Some("99")),
            31
        );
    }

    #[test]
    fn pool_is_bframes_plus_lookahead_plus_two_floored_at_three() {
        // F2: the bare formula's 2 is floored to 3 (a two-slot ring cannot recover from one
        // orphaned publication; see `MIN_INPUT_POOL`).
        assert_eq!(input_pool_size_for(0, 0), 3);
        assert_eq!(input_pool_size_for(0, 3), 5);
        assert_eq!(input_pool_size_for(8, 3), 13);
        // The old formula, kept here as the thing the change removes.
        assert_eq!(4 + 20 + 3, 27);
        // 4K NV12 is 12_441_600 bytes; the pool drop is 14 textures.
        let saved = (27 - 13) * 12_441_600u64;
        assert_eq!(saved, 174_182_400);
    }

    /// Pool size derived from the profile, with the environment pinned so the test is repeatable.
    fn pool_for(config: &Config) -> usize {
        config.latency_settings_with(None).pool
    }

    #[test]
    fn target_profiles_select_the_documented_latency_knobs() {
        let base = config(Codec::Hevc, false, 3);

        // Recording: the quality-first profile from today (look-ahead 8 + multipass).
        let rec = base.clone().recording_defaults();
        assert_eq!(rec.lookahead, Config::RECORDING_LOOKAHEAD);
        assert!(rec.lookahead);
        assert_eq!(rec.multipass, Config::RECORDING_MULTIPASS);
        assert!(rec.multipass);
        assert!(rec.b_ref);
        assert_eq!(rec.lookahead_depth_with(None), Config::DEFAULT_LOOKAHEAD);
        assert_eq!(rec.lookahead_depth_with(None), 8);
        assert_eq!(pool_for(&rec), 13);

        // Live: no look-ahead, no multipass, no B-frames as references.
        let live = base.clone().live_defaults();
        assert_eq!(live.lookahead, Config::LIVE_LOOKAHEAD);
        assert!(!live.lookahead);
        assert_eq!(live.multipass, Config::LIVE_MULTIPASS);
        assert!(!live.multipass);
        assert!(!live.b_ref);
        assert_eq!(live.lookahead_depth_with(None), 0);
        assert_eq!(pool_for(&live), 5);

        // Replay: live-ish, plus a short GOP (two seconds by default).
        let replay = base.clone().replay_defaults();
        assert!(!replay.lookahead);
        assert!(!replay.multipass);
        assert!(!replay.b_ref);
        assert_eq!(replay.lookahead_depth_with(None), 0);
        assert_eq!(pool_for(&replay), 5);
        assert_eq!(
            replay.keyframe_interval_frames,
            base.fps * Config::REPLAY_GOP_SECS
        );
    }

    #[test]
    fn replay_gop_is_short_and_follows_the_segment() {
        let mut base = config(Codec::Hevc, false, 2);
        base.keyframe_interval_frames = 600; // ten seconds at 60 fps

        // Recording keeps the caller's GOP.
        assert_eq!(
            base.clone().recording_defaults().keyframe_interval_frames,
            600
        );
        // Replay never lengthens it, and shortens it to two seconds by default.
        assert_eq!(
            base.clone().replay_defaults().keyframe_interval_frames,
            2 * 60
        );
        // A segment shorter than that is the GOP.
        assert_eq!(
            base.clone()
                .replay_defaults_for_segment(1)
                .keyframe_interval_frames,
            60
        );
        assert_eq!(
            base.replay_defaults_for_segment(5).keyframe_interval_frames,
            5 * 60
        );

        let mut already_short = config(Codec::Hevc, false, 2);
        already_short.keyframe_interval_frames = 30;
        assert_eq!(already_short.replay_defaults().keyframe_interval_frames, 30);
    }

    #[test]
    fn env_override_precedence_follows_the_profile() {
        let rec = config(Codec::Hevc, false, 3).recording_defaults();
        // The explicit override wins over the recording default...
        assert_eq!(rec.lookahead_depth_with(Some("0")), 0);
        assert_eq!(rec.lookahead_depth_with(Some("4")), 4);
        // ...and an unparseable value falls back to the recording default.
        assert_eq!(
            rec.lookahead_depth_with(Some(" nope ")),
            Config::DEFAULT_LOOKAHEAD
        );
        // Clamped to 31 - B-frames (3).
        assert_eq!(rec.lookahead_depth_with(Some("99")), 28);

        // The override cannot enable look-ahead on live or replay: the bool is off, so depth is 0.
        for profile in [
            config(Codec::Hevc, false, 3).live_defaults(),
            config(Codec::Hevc, false, 3).replay_defaults(),
        ] {
            assert_eq!(profile.lookahead_depth_with(Some("12")), 0);
        }
    }

    #[test]
    fn pool_sizes_are_derived_from_the_profile() {
        let hevc = config(Codec::Hevc, false, 3);
        assert_eq!(pool_for(&hevc.clone().recording_defaults()), 13);
        assert_eq!(pool_for(&hevc.clone().live_defaults()), 5);
        assert_eq!(pool_for(&hevc.replay_defaults()), 5);

        // AV1 ignores B-frames, so the pool is only look-ahead + 2.
        let av1 = config(Codec::Av1, false, 3);
        assert_eq!(pool_for(&av1.clone().recording_defaults()), 10);
        // Live AV1 is 0 look-ahead + 2 = 2, floored to 3 by F2.
        assert_eq!(pool_for(&av1.live_defaults()), 3);
    }

    #[test]
    fn helpers_only_change_their_latency_knobs() {
        let base = config(Codec::Hevc, false, 3);

        // The existing single-encoder path (a literal Config with look-ahead off) is unchanged:
        // no helper is applied implicitly.
        assert_eq!(base.lookahead_depth_with(None), 0);
        assert_eq!(pool_for(&base), 5);
        let plain = base.latency_settings_with(None);
        assert_eq!(plain.lookahead, 0);
        assert_eq!(plain.bframes, 3);
        assert!(plain.multipass);
        assert_eq!(plain.pool, 5);

        // Applying the recording helper sets exactly the three target knobs.
        let mut expected = base.clone();
        expected.lookahead = true;
        expected.multipass = true;
        expected.b_ref = true;
        assert_eq!(base.clone().recording_defaults(), expected);

        // Live defaults are idempotent.
        let live = base.live_defaults();
        assert_eq!(live.clone().live_defaults(), live);
    }

    #[test]
    fn latency_settings_display_states_all_four_values() {
        let rec = config(Codec::Hevc, false, 3)
            .recording_defaults()
            .latency_settings_with(None);
        assert_eq!(
            rec.to_string(),
            "look-ahead 8 frame(s), B-frames 3, multipass on, 13-texture NV12 pool"
        );

        let live = config(Codec::Hevc, false, 3)
            .live_defaults()
            .latency_settings_with(None);
        assert_eq!(
            live.to_string(),
            "look-ahead 0 frame(s), B-frames 3, multipass off, 5-texture NV12 pool"
        );
    }

    #[test]
    fn each_target_profile_applies_its_documented_knobs() {
        use crate::share::ConfigHash;

        // The stream parameters the engine builds before applying a profile (HEVC, 60 fps, CQ 20,
        // p6, 2 s GOP, 3 B-frames).
        let base = config(Codec::Hevc, false, 3);

        let record = base.clone().with_profile(TargetProfile::Record, 0);
        assert!(record.lookahead, "a recording looks ahead");
        assert!(record.multipass, "a recording runs the first pass");
        assert!(record.b_ref, "a recording uses B-frames as references");
        assert_eq!(pool_for(&record), 13);
        assert_eq!(
            record.keyframe_interval_frames, base.keyframe_interval_frames,
            "a recording keeps the caller's GOP"
        );

        let live = base.clone().with_profile(TargetProfile::Live, 99);
        assert!(!live.lookahead);
        assert!(!live.multipass);
        assert!(!live.b_ref);
        assert_eq!(pool_for(&live), 5);
        assert_eq!(
            live.keyframe_interval_frames, base.keyframe_interval_frames,
            "a live stream ignores the replay segment length"
        );

        // Replay is the live profile with the GOP capped at the segment: a 10 s GOP becomes 2 s.
        let mut long = base.clone();
        long.keyframe_interval_frames = 600;
        let replay = long.clone().with_profile(TargetProfile::Replay, 2);
        assert!(!replay.lookahead && !replay.multipass && !replay.b_ref);
        assert_eq!(pool_for(&replay), 5);
        assert_eq!(replay.keyframe_interval_frames, 120);
        // The profile only sets its own knobs: every stream parameter is untouched.
        assert_eq!(
            (
                record.codec,
                record.input,
                record.output,
                record.fps,
                record.rate,
                record.preset,
                record.bframes
            ),
            (
                base.codec,
                base.input,
                base.output,
                base.fps,
                base.rate,
                base.preset,
                base.bframes
            )
        );
        // Identical stream parameters at the same size still hash together when the profile is the
        // same, so two consumers of one stream share a session.
        assert_eq!(
            ConfigHash::of(&record),
            ConfigHash::of(&base.clone().with_profile(TargetProfile::Record, 0))
        );
    }

    #[test]
    fn unknown_profile_names_fall_back_to_the_latency_first_profile() {
        assert_eq!(TargetProfile::from_name("record"), TargetProfile::Record);
        assert_eq!(
            TargetProfile::from_name(" Recording "),
            TargetProfile::Record
        );
        assert_eq!(TargetProfile::from_name("file"), TargetProfile::Record);
        assert_eq!(TargetProfile::from_name("stream"), TargetProfile::Live);
        assert_eq!(TargetProfile::from_name("replay"), TargetProfile::Replay);
        assert_eq!(TargetProfile::from_name("BUFFER"), TargetProfile::Replay);

        // A name this build does not know must not quietly turn into a quality-first recording:
        // it stays latency-first (documented in `TargetProfile::FALLBACK`).
        assert_eq!(TargetProfile::FALLBACK, TargetProfile::Live);
        for unknown in ["", "ultra", "thunderhead"] {
            let profile = TargetProfile::from_name(unknown);
            assert_eq!(
                profile,
                TargetProfile::FALLBACK,
                "{unknown:?} must fall back to the documented profile"
            );
            let applied = config(Codec::Hevc, false, 3).with_profile(profile, 2);
            assert!(!applied.lookahead && !applied.multipass && !applied.b_ref);
            assert_eq!(pool_for(&applied), 5);
        }
    }

    #[test]
    fn profiles_group_identical_configs_and_split_different_ones() {
        use crate::share::ConfigHash;

        let base = config(Codec::Hevc, false, 3);
        let record = base.clone().with_profile(TargetProfile::Record, 0);
        let live = base.clone().with_profile(TargetProfile::Live, 0);
        let replay = base.clone().with_profile(TargetProfile::Replay, 2);
        let h_record = ConfigHash::of(&record);
        let h_live = ConfigHash::of(&live);

        // Identical profile, identical hash: one session, one NV12 ring for both consumers.
        assert_eq!(
            h_record,
            ConfigHash::of(&base.clone().with_profile(TargetProfile::Record, 0))
        );
        assert_eq!(
            h_live,
            ConfigHash::of(&base.clone().with_profile(TargetProfile::Live, 0))
        );

        // Different profiles stay different sessions even at the same size (the B1 stream + record
        // case): the split is the product decision, not an accident of the hash.
        assert_ne!(h_record, h_live);
        assert_ne!(h_record, ConfigHash::of(&replay));

        // Replay shares the live encoding identity (the hash deliberately excludes the GOP, see
        // `share`); only the keyframe cadence differs, so the registry keeps it a second session.
        assert_eq!(h_live, ConfigHash::of(&replay));
        let mut long = base.clone();
        long.keyframe_interval_frames = 600;
        let short_replay = long.with_profile(TargetProfile::Replay, 1);
        assert_eq!(h_live, ConfigHash::of(&short_replay));
        assert_ne!(
            short_replay.keyframe_interval_frames, live.keyframe_interval_frames,
            "the replay cadence is what the registry splits on"
        );
    }

    #[test]
    fn the_once_per_session_line_names_the_profile_and_the_chosen_settings() {
        let base = config(Codec::Hevc, false, 3);

        let record = base.clone().with_profile(TargetProfile::Record, 0);
        assert_eq!(record.profile_label(), "record");
        assert_eq!(
            record.session_settings_with(None),
            "VBR 6000 kbps (max 9000, vbv 2.0 s), p6, keyframe 120 frames = 2.00 s at 60 fps, \
             B-frames 3, look-ahead 8 frame(s), multipass on, hq tuning, 13-texture NV12 pool"
        );

        let live = base.clone().with_profile(TargetProfile::Live, 0);
        assert_eq!(live.profile_label(), "live");
        assert_eq!(
            live.session_settings_with(None),
            "VBR 6000 kbps (max 9000, vbv 2.0 s), p6, keyframe 120 frames = 2.00 s at 60 fps, \
             B-frames 3, look-ahead 0 frame(s), multipass off, hq tuning, 5-texture NV12 pool"
        );

        // Replay reports the live profile it applies; the line's GOP is what makes a replay
        // buffer's short cadence visible.
        let mut long = base.clone();
        long.keyframe_interval_frames = 600;
        let replay = long.with_profile(TargetProfile::Replay, 2);
        assert_eq!(replay.profile_label(), "live");
        assert!(replay
            .session_settings_with(None)
            .contains("keyframe 120 frames = 2.00 s at 60 fps"));

        // A hand-built config that mixes the knobs must not claim to be a target profile.
        assert_eq!(base.profile_label(), "custom");
    }

    // ---- E11: what the UI shows vs what NVENC receives ----

    /// The three profiles a user can run, from one set of "UI" settings, as the engine builds them.
    fn profiles() -> Vec<(&'static str, Config)> {
        let base = Config {
            codec: Codec::H264,
            input: (1920, 1080),
            output: (1920, 1080),
            fps: 60,
            rate: Rate::Vbr(6000),
            preset: 5,
            // The UI's 2 s, in frames.
            keyframe_interval_frames: 120,
            lookahead: false,
            multipass: false,
            bframes: 2,
            b_ref: false,
        };
        vec![
            (
                "record",
                base.clone().with_profile(TargetProfile::Record, 0),
            ),
            ("live", base.clone().with_profile(TargetProfile::Live, 0)),
            (
                "replay (5 s segment)",
                base.clone().with_profile(TargetProfile::Replay, 5),
            ),
        ]
    }

    fn apply(config: &Config, limits: DriverLimits) -> AppliedConfig {
        AppliedConfig::from_config(
            config,
            config.lookahead_depth_with(None) as u16,
            config.effective_bframes(),
            config.multipass,
            limits,
            "hq",
        )
    }

    #[test]
    fn the_rate_control_is_what_the_ui_says_for_every_profile() {
        for (name, config) in profiles() {
            let applied = apply(&config, DriverLimits::UNKNOWN);
            match (config.rate, applied.rate) {
                (Rate::Vbr(k), AppliedRate::Vbr { average_bps, .. }) => {
                    assert_eq!(average_bps, k * 1000, "{name}: VBR target")
                }
                (Rate::Cbr(k), AppliedRate::Cbr { average_bps, .. }) => {
                    assert_eq!(average_bps, k * 1000, "{name}: CBR target")
                }
                (Rate::Quality(q), AppliedRate::Quality { cq }) => {
                    assert_eq!(cq, q.clamp(1, 51), "{name}: CQ")
                }
                (Rate::Cqp(q), AppliedRate::Cqp { qp }) => {
                    assert_eq!(qp, q.min(51), "{name}: QP")
                }
                (want, got) => panic!("{name}: {want:?} became {got:?}"),
            }
        }
    }

    #[test]
    fn the_bitrate_or_quality_is_what_the_ui_says_for_every_profile() {
        // CBR: average = max = VBV = initial, i.e. one second of bits; VBR: 1.5x peak, 2 s VBV;
        // Quality: the CQ value and no bitrate at all (NVENC's own semantics).
        let mut cbr = profiles()[1].1.clone();
        cbr.rate = Rate::Cbr(6000);
        assert_eq!(
            apply(&cbr, DriverLimits::UNKNOWN).rate,
            AppliedRate::Cbr {
                average_bps: 6_000_000,
                max_bps: 6_000_000,
                vbv_bits: 6_000_000,
                initial_bits: 6_000_000
            }
        );
        let mut vbr = profiles()[1].1.clone();
        vbr.rate = Rate::Vbr(6000);
        assert_eq!(
            apply(&vbr, DriverLimits::UNKNOWN).rate,
            AppliedRate::Vbr {
                average_bps: 6_000_000,
                max_bps: 9_000_000,
                vbv_bits: 12_000_000
            }
        );
        for (name, config) in profiles() {
            let mut quality = config.clone();
            quality.rate = Rate::Quality(20);
            assert_eq!(
                apply(&quality, DriverLimits::UNKNOWN).rate,
                AppliedRate::Quality { cq: 20 },
                "{name}: CQ"
            );
        }
    }

    #[test]
    fn the_preset_is_what_the_ui_says_for_every_profile() {
        // The engine resolves `p1`..`p7` (and the catalog's default); nothing here may substitute a
        // different preset, which is what made a "Quality" preset secretly p5 before.
        for (name, config) in profiles() {
            for preset in 1..=7u8 {
                let mut c = config.clone();
                c.preset = preset;
                assert_eq!(
                    apply(&c, DriverLimits::UNKNOWN).preset,
                    preset,
                    "{name}: p{preset}"
                );
            }
        }
    }

    #[test]
    fn the_keyframe_interval_is_what_the_ui_says_for_every_profile() {
        for (name, config) in profiles() {
            // 2 s at 60 fps is 120 frames: exactly two seconds, not a rounded-off 2.58.
            let applied = apply(&config, DriverLimits::UNKNOWN);
            assert_eq!(applied.gop_frames, 120, "{name}");
            assert!(
                (applied.gop_seconds() - 2.0).abs() < 1e-9,
                "{name}: {} s",
                applied.gop_seconds()
            );
        }
        // The replay profile caps the GOP at its segment: a UI 10 s becomes the segment's 5 s, and
        // that is the one documented divergence (the buffer must start every piece on a keyframe).
        let mut long = profiles()[2].1.clone();
        long.keyframe_interval_frames = 600;
        let replay = long.with_profile(TargetProfile::Replay, 5);
        let applied = apply(&replay, DriverLimits::UNKNOWN);
        assert_eq!(applied.gop_frames, 300, "5 s at 60 fps");
        assert!((applied.gop_seconds() - 5.0).abs() < 1e-9);
    }

    #[test]
    fn the_b_frames_are_what_the_ui_says_for_every_profile() {
        for (name, config) in profiles() {
            for bframes in 0..=4u32 {
                let mut c = config.clone();
                c.bframes = bframes;
                assert_eq!(
                    apply(&c, DriverLimits::UNKNOWN).bframes,
                    bframes,
                    "{name}: {bframes} B-frames"
                );
            }
        }
        // AV1 supports no B-frames, and the applied value says 0 rather than echoing the setting.
        let mut av1 = profiles()[1].1.clone();
        av1.codec = Codec::Av1;
        av1.bframes = 3;
        assert_eq!(apply(&av1, DriverLimits::UNKNOWN).bframes, 0);
    }

    #[test]
    fn the_driver_limits_are_applied_and_reported_not_silent() {
        let mut live = profiles()[1].1.clone();
        live.bframes = 3;
        // A GPU whose maximum is 2: the applied value is 2 and the line says what was asked for.
        let capped = apply(
            &live,
            DriverLimits {
                max_bframes: Some(2),
                lookahead: true,
                ten_bit_encode: false,
            },
        );
        assert_eq!(capped.bframes, 2);
        assert_eq!(capped.bframes_limited_from, Some(3));
        assert!(capped.describe().contains("asked 3, driver max 2"));
        // A failed capability query (None) must not silently drop B-frames.
        assert_eq!(apply(&live, DriverLimits::UNKNOWN).bframes, 3);
        // A GPU without look-ahead gets 0 and says so, instead of setting a depth NVENC ignores.
        let mut record = profiles()[0].1.clone();
        record.lookahead = true;
        let no_la = apply(
            &record,
            DriverLimits {
                max_bframes: None,
                lookahead: false,
                ten_bit_encode: false,
            },
        );
        assert_eq!(no_la.lookahead, 0);
        assert!(no_la.lookahead_limited_off);
        assert!(no_la.describe().contains("this GPU has none"));
    }

    #[test]
    fn the_profile_and_bit_depth_follow_the_codec_and_the_driver() {
        // H.264 always asks for the High profile (the FFmpeg path asks for the same).
        let mut h264 = profiles()[1].1.clone();
        h264.codec = Codec::H264;
        let applied = apply(&h264, DriverLimits::UNKNOWN);
        assert!(applied.h264_high_profile);
        assert!(!applied.av1_10bit_internal);
        assert!(applied.describe().contains("High profile"));

        // HEVC keeps NVENC's default profile: no High-profile claim and no bit-depth claim.
        let mut hevc = profiles()[1].1.clone();
        hevc.codec = Codec::Hevc;
        let applied = apply(&hevc, DriverLimits::UNKNOWN);
        assert!(!applied.h264_high_profile);
        assert!(!applied.av1_10bit_internal);
        assert!(!applied.describe().contains("High profile"));
        assert!(!applied.describe().contains("10-bit"));

        // AV1 asks for 10-bit internal precision only where the driver confirms it supports it.
        let mut av1 = profiles()[1].1.clone();
        av1.codec = Codec::Av1;
        let no_10bit = apply(&av1, DriverLimits::UNKNOWN);
        assert!(!no_10bit.av1_10bit_internal);
        assert!(!no_10bit.describe().contains("10-bit"));
        let with_10bit = apply(
            &av1,
            DriverLimits {
                max_bframes: None,
                lookahead: true,
                ten_bit_encode: true,
            },
        );
        assert!(with_10bit.av1_10bit_internal);
        assert!(with_10bit.describe().contains("10-bit internal precision"));
    }

    #[test]
    fn the_quality_field_is_clamped_to_the_nvenc_range() {
        // The UI's quality slider allows 0..=63; NVENC's CQ is 1..=51 (0 means "no target"), and a
        // constant QP is 0..=51. Both ends are clamped in the one place the FFmpeg path clamps them
        // too, so the two paths cannot disagree.
        for (q, cq, qp) in [(0u8, 1u8, 0u8), (20, 20, 20), (51, 51, 51), (63, 51, 51)] {
            let mut c = profiles()[1].1.clone();
            c.rate = Rate::Quality(q);
            assert_eq!(
                apply(&c, DriverLimits::UNKNOWN).rate,
                AppliedRate::Quality { cq },
                "quality {q}"
            );
            c.rate = Rate::Cqp(q);
            assert_eq!(
                apply(&c, DriverLimits::UNKNOWN).rate,
                AppliedRate::Cqp { qp },
                "QP {q}"
            );
        }
    }

    /// The report table for the audit's §E11: every field, every profile, and the value NVENC gets.
    #[test]
    fn the_applied_table_matches_the_ui_for_every_profile_and_field() {
        println!("\nprofile | field | UI / setting | applied to NVENC");
        for (name, config) in profiles() {
            let applied = apply(&config, DriverLimits::UNKNOWN);
            println!(
                "{name} | rate control | {:?} | {}",
                config.rate,
                applied.describe().split(',').next().unwrap_or_default()
            );
            println!(
                "{name} | bitrate / quality | {:?} | {:?}",
                config.rate, applied.rate
            );
            println!("{name} | preset | p{} | p{}", config.preset, applied.preset);
            println!(
                "{name} | keyframe | {} frames | {} frames = {:.2} s",
                config.keyframe_interval_frames,
                applied.gop_frames,
                applied.gop_seconds()
            );
            println!(
                "{name} | B-frames | {} | {}",
                config.bframes, applied.bframes
            );
        }
        println!();
    }

    /// The session-limit class must catch both shapes the product can produce (this crate's typed
    /// error and FFmpeg's own line) and nothing else — in particular not a lost device, and not a
    /// generic out-of-memory without the driver's status.
    #[test]
    fn the_session_limit_is_recognised_from_this_crate_and_from_ffmpeg() {
        // FFmpeg's nvenc wrapper, verbatim, when `nvEncOpenEncodeSessionEx` reports the limit.
        assert!(is_session_limit_message(
            "OpenEncodeSessionEx failed: out of memory (10): (no details)"
        ));
        // This crate's typed error from `open_session_error`.
        assert!(is_session_limit_message(&format!(
            "NVENC open session failed (status 10, NV_ENC_ERR_OUT_OF_MEMORY): {SESSION_LIMIT_MARKER} - \
             {SESSION_LIMIT_HINT}"
        )));
        // The FFmpeg line as the output's stop report carries it (the writer's message, then the
        // driver's line appended by the late-line upgrade).
        assert!(is_session_limit_message(
            "FFmpeg stopped accepting video: OpenEncodeSessionEx failed: out of memory (10)"
        ));
        assert!(is_session_limit_message("out of sessions"));
        assert!(is_session_limit_message("too many concurrent encoders"));

        // Not this class: a lost device (the retryable case), a plain GPU out-of-memory with no
        // driver status, a missing encoder, and a disk error.
        assert!(!is_session_limit_message(
            "device lost, the encoder session went with it"
        ));
        assert!(!is_session_limit_message(
            "DXGI_ERROR_DEVICE_REMOVED (0x887A0005)"
        ));
        assert!(!is_session_limit_message("CUDA_ERROR_OUT_OF_MEMORY"));
        assert!(!is_session_limit_message("Unknown encoder 'hevc_nvenc'"));
        assert!(!is_session_limit_message("No space left on device"));
    }
}
