//! Hardware video encoding through Media Foundation, for AMD and Intel graphics cards (and any other
//! encoder Windows offers). NVIDIA cards have `ferrous-nvenc`.
//!
//! **Not part of the app yet.** It has been run against Microsoft's software encoder, which proves
//! the shared part, and never against a graphics card. AMD and Intel encoding in the app goes through
//! FFmpeg until [`check`] has passed on real cards.
//!
//! * [`probe`] lists the graphics cards and the encoders Windows has for them.
//! * [`Encoder`] compresses pictures on a thread of its own and hands the packets to a [`Sink`].
//! * [`check`] encodes two seconds on every card and writes down how it went.
//!
//! What it does not do: scale (pictures come at the size they are encoded at), pictures that refer to
//! later ones, 10-bit, AV1.

#[cfg(windows)]
pub mod check;
#[cfg(windows)]
pub mod interop;
#[cfg(windows)]
pub mod probe;
#[cfg(windows)]
mod worker;

mod error;
pub use error::{Error, ErrorClass, Result};
#[cfg(windows)]
pub use interop::{Backend, MftSession, Picture};
#[cfg(windows)]
pub use worker::Encoder;

/// What to compress to.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Codec {
    H264,
    Hevc,
}

/// How the encoder should spend its bits.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Rate {
    /// Constant bit rate (streaming), kbps.
    Cbr(u32),
    /// Variable bit rate around a target, kbps.
    Vbr(u32),
    /// Constant quality, 1 to 100. Each maker's scale is its own.
    Quality(u8),
}

/// Encoder configuration: codec, sizes, frame rate and rate control.
#[derive(Clone, Debug, PartialEq)]
pub struct Config {
    pub codec: Codec,
    /// The size pictures come at.
    pub input: (u32, u32),
    /// The size they are encoded at. Has to be the same: see the crate's notes.
    pub output: (u32, u32),
    pub fps: u32,
    pub rate: Rate,
    /// 0 is fastest, 100 is best looking.
    pub preset: u8,
    pub keyframe_interval_frames: u32,
}

/// Where compressed pictures go. Returning `false` stops the encoder.
pub type Sink = Box<dyn FnMut(Packet<'_>) -> bool + Send>;

/// One compressed picture, in the order a decoder needs them. The same fields as
/// `ferrous_nvenc::Packet`.
#[derive(Clone, Copy, Debug)]
pub struct Packet<'a> {
    pub data: &'a [u8],
    /// When it is shown, in frames from the first.
    pub pts: u64,
    /// When it is decoded, in frames; never after `pts`.
    pub dts: i64,
    pub keyframe: bool,
}

/// A [`Packet`] that holds its own bytes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OwnedPacket {
    pub data: Vec<u8>,
    pub pts: u64,
    pub dts: i64,
    pub keyframe: bool,
}

impl OwnedPacket {
    /// Borrowed view of this owned packet.
    pub fn as_packet(&self) -> Packet<'_> {
        Packet {
            data: &self.data,
            pts: self.pts,
            dts: self.dts,
            keyframe: self.keyframe,
        }
    }
}

const SECOND: u64 = 10_000_000;

/// Frames to Media Foundation's unit, 100 ns, rounded down.
pub fn pts_frames_to_100ns(pts: u64, fps: u32) -> i64 {
    (pts.saturating_mul(SECOND) / u64::from(fps.max(1))) as i64
}

/// The frame a time from [`pts_frames_to_100ns`] stands for.
pub fn pts_100ns_to_frames(time: i64, fps: u32) -> u64 {
    let time = time.max(0) as u64;
    (time.saturating_mul(u64::from(fps.max(1))) + SECOND / 2) / SECOND
}

/// Whether `data` (Annex B) has the stream's parameter sets in it. A keyframe without them can't be
/// joined at.
pub fn has_parameter_sets(codec: Codec, data: &[u8]) -> bool {
    nal_types(codec, data).any(|t| match codec {
        Codec::H264 => t == 7,
        Codec::Hevc => t == 33,
    })
}

/// The kinds of unit in an Annex B stream, in order.
pub fn nal_types(codec: Codec, data: &[u8]) -> impl Iterator<Item = u8> + '_ {
    data.windows(4)
        .filter(|w| w[..3] == [0, 0, 1])
        .map(move |w| match codec {
            Codec::H264 => w[3] & 0x1f,
            Codec::Hevc => w[3] >> 1 & 0x3f,
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times_convert_there_and_back() {
        assert_eq!(pts_frames_to_100ns(1, 60), 166_666);
        assert_eq!(pts_frames_to_100ns(60, 60), 10_000_000);
        for fps in [24, 25, 30, 48, 50, 60, 120, 144, 240] {
            for pts in (0..2_000).chain(5_000_000..5_002_000) {
                let t = pts_frames_to_100ns(pts, fps);
                assert_eq!(pts_100ns_to_frames(t, fps), pts, "{pts} at {fps}");
            }
        }
        assert_eq!(pts_frames_to_100ns(5, 0), 50_000_000);
    }

    #[test]
    fn parameter_sets_are_found_after_either_start_code() {
        let short = [0, 0, 1, 0x67, 1, 2, 0, 0, 1, 0x65, 9];
        let long = [0, 0, 0, 1, 0x67, 1, 2, 0, 0, 0, 1, 0x65, 9];
        assert!(has_parameter_sets(Codec::H264, &short));
        assert!(has_parameter_sets(Codec::H264, &long));
        assert!(!has_parameter_sets(Codec::H264, &[0, 0, 0, 1, 0x65, 9]));
        assert!(has_parameter_sets(Codec::Hevc, &[0, 0, 0, 1, 33 << 1, 1]));
        assert!(!has_parameter_sets(Codec::Hevc, &[0, 0, 0, 1, 19 << 1, 1]));
        assert!(!has_parameter_sets(Codec::H264, &[]));
    }
}
