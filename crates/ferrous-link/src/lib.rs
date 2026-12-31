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
pub mod gpu_path;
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

/// Default Link TCP port.
pub const DEFAULT_PORT: u16 = 47778;

/// How long a consumer's request for pixels is honoured before the GPU preference is re-asserted
/// (AUDIT-LINK-FULL C8/L9). [`LinkReceiver::latest_frame`] cannot convert a shared GPU picture, so
/// taking one clears [`set_gpu_frames`]; the engine treats that as a request for pixels rather than
/// the setting being switched off, and re-asserts its own choice after this long. It matches the
/// media source's `CPU_GRACE` (a poll once a second keeps CPU pictures coming; a purely GPU
/// consumer never asks).
pub const PIXELS_REQUEST_GRACE: std::time::Duration = std::time::Duration::from_secs(2);

/// The adapter (as a LUID) the compositor draws on while it wants Link pictures kept on the GPU, or
/// `i64::MIN` for "no". Set by the engine from the "Keep Link pictures on the GPU" setting, and cleared when
/// the compositor can't take shared textures; the decoder reads it for every picture.
static GPU_FRAMES: std::sync::atomic::AtomicI64 = std::sync::atomic::AtomicI64::new(i64::MIN);

/// Turns GPU-resident Link pictures on (for decoders on the adapter with this LUID) or off.
///
/// `None` also means "a consumer needs readable pixels": [`LinkReceiver::latest_frame`] calls it when
/// it has to throw away a shared GPU picture. The decoders read this for every picture (see
/// [`gpu_path`]), so a cleared preference costs memory-read pictures from then on - which is why the
/// engine re-asserts its own choice after [`PIXELS_REQUEST_GRACE`] instead of leaving the path off.
pub fn set_gpu_frames(adapter_luid: Option<i64>) {
    let v = adapter_luid.map_or(i64::MIN, |l| if l == i64::MIN { 0 } else { l });
    GPU_FRAMES.store(v, std::sync::atomic::Ordering::Relaxed);
}

/// What the decoders see: the adapter the compositor asked for, or `None` for pictures in memory.
/// The engine reads it to tell "the setting is off" from "a consumer asked for pixels".
pub fn gpu_frames_wanted() -> Option<i64> {
    gpu_frames()
}

/// The adapter a fresh decoder device lands on without being told (DXGI's adapter 0), as a LUID.
///
/// The engine hands [`set_gpu_frames`] the compositor's adapter. A harness with no compositor
/// (`link_soak --gpu-frames`) hands it this instead, so the decoder's own device is on the adapter it
/// is asked to publish on and the GPU picture path can be measured without the app (AUDIT-LINK-FULL
/// L9/L10).
#[cfg(windows)]
pub fn default_adapter_luid() -> Option<i64> {
    use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, IDXGIFactory1};
    // SAFETY: plain DXGI enumeration; every call's failure is "no adapter to report".
    unsafe {
        let factory: IDXGIFactory1 = CreateDXGIFactory1().ok()?;
        let adapter = factory.EnumAdapters1(0).ok()?;
        let desc = adapter.GetDesc1().ok()?;
        Some((i64::from(desc.AdapterLuid.HighPart) << 32) | i64::from(desc.AdapterLuid.LowPart))
    }
}

pub(crate) fn gpu_frames() -> Option<i64> {
    let v = GPU_FRAMES.load(std::sync::atomic::Ordering::Relaxed);
    (v != i64::MIN).then_some(v)
}
