//! **Ferrous Link**: send video and audio between Ferrous instances on
//! a local network, e.g. from a gaming PC to a streaming PC. It follows the
//! idea of the obs-teleport plugin, with more options:
//!
//! - automatic discovery (UDP multicast beacons), or connect by address
//! - per-link codec: parallel JPEG (lowest latency), lossless LZ4 delta
//!   (keeps alpha, ideal for overlays), or hardware H.264/HEVC via FFmpeg
//!   (lowest bandwidth)
//! - send the program output, any scene, or a single source
//! - per-link resolution, frame rate and audio-track choice
//! - optional pairing PIN, which also encrypts the link (ChaCha20-Poly1305)
//! - live stats on both ends: bandwidth, latency, dropped frames
//!
//! The receive side also measures its own B11 stages (socket read → decode → handed to the
//! consumer) on a monotonic local clock, with fixed-size p50/p95 windows and
//! received/decoded/displayed/dropped/late counters. This is local only: the wire protocol is
//! unchanged. Timing is on by default; set `FERROUS_LINK_STATS=0` to make it a zero-cost branch,
//! and `FERROUS_PERF_LOG=1` (the engine's usual perf log switch) to log the summary every few
//! seconds. See `timing.rs` for the clock-domain rules and how the engine should combine these
//! numbers with capture/compose/encode stamps into one end-to-end budget.
//!
//! [`receiver::ReceiverStats::quality_snapshot`] adds the other half of "why is the link bad":
//! arrival jitter, missing frame slots, reordered and late frames, and decode p50/p95/p99 over a
//! 300-frame window ([`LinkQuality`]). It is measured at the receiver from the sender's per-frame
//! timestamp, so the wire protocol is unchanged there too; `quality.rs` has the definitions.

pub mod codec;
pub mod discovery;
#[cfg(feature = "fuzzing")]
#[doc(hidden)]
pub mod fuzz;
#[cfg(windows)]
pub mod gpu_ring;
#[cfg(windows)]
mod mfdec;
pub(crate) mod native;
mod pake;
pub mod protocol;
mod quality;
pub mod receiver;
pub mod sender;
mod timing;
pub mod ts;
pub mod tsdemux;

pub use discovery::{discovered, Announcement};
pub use quality::LinkQuality;
pub use receiver::{LinkReceiver, LinkSession, ReceiverStats};
pub use sender::{LinkSender, SenderStats};
pub use timing::LatencySummary;

pub const DEFAULT_PORT: u16 = 47778;

/// The adapter (as a LUID) the compositor draws on while it wants Link pictures kept on the GPU, or
/// `i64::MIN` for "no". Set by the engine from the "Keep Link pictures on the GPU" setting, and cleared when
/// the compositor can't take shared textures; the decoder reads it for every picture.
static GPU_FRAMES: std::sync::atomic::AtomicI64 = std::sync::atomic::AtomicI64::new(i64::MIN);

/// Turns GPU-resident Link pictures on (for decoders on the adapter with this LUID) or off.
pub fn set_gpu_frames(adapter_luid: Option<i64>) {
    let v = adapter_luid.map_or(i64::MIN, |l| if l == i64::MIN { 0 } else { l });
    GPU_FRAMES.store(v, std::sync::atomic::Ordering::Relaxed);
}

pub(crate) fn gpu_frames() -> Option<i64> {
    let v = GPU_FRAMES.load(std::sync::atomic::Ordering::Relaxed);
    (v != i64::MIN).then_some(v)
}
