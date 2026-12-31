//! GPU pass-timestamp machinery: the query layout, the side-render timers, and the read-back.
//!
//! Split out of `gpu.rs` so the timestamp layout lives in one place — it was the most-collided block
//! in that file. The constants below are the single source of truth for where each timed pass's
//! queries land in the resolve buffer and in a slot's read buffer; [`crate::gpu::GpuCompositor`]
//! records the marks and resolves them, and [`Timing::read`] turns the mapped bytes into milliseconds.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

/// NV12 conversion passes timed per frame (the rest still run, just unmeasured).
pub(super) const YUV_TIMED: u32 = 4;
/// Timestamp results for the conversion passes are resolved here (a multiple of the resolve alignment).
pub(super) const YUV_TS_OFFSET: u64 = 256;
/// The compose-submit pair: two queries written on the command encoder itself (before the first pass
/// and after the last command), so `record` reports the whole submission - the passes, the copies and
/// restore passes between them, and the encoder feed - not just the timed render passes. Written only
/// when the device has `TIMESTAMP_QUERY_INSIDE_ENCODERS`.
pub(super) const TOTAL_TS_INDEX: u32 = 2 + 2 * YUV_TIMED;
/// 256-aligned resolve offset for the compose pair (after the NV12 results).
pub(super) const TOTAL_TS_OFFSET: u64 = 512;
/// Where the compose pair lands in a slot's read buffer (after the main pair and the NV12 pairs).
pub(super) const TOTAL_TS_SLOT: u64 = 16 + 16 * YUV_TIMED as u64;
/// Segment marks inside one compose submission: after the compose passes, after the shared-canvas
/// copy and its restore, after the BGRA read-back copy, and after the preview. `compose total`
/// already spans the whole submission, so `other` in the perf line is what the named passes do not
/// cover; these marks split that remainder into work a reader can name, instead of leaving it as a
/// residual nobody can attribute (see `PERF-3D-ENGINE.md` and the `other 36.22` line).
pub(super) const SEG_TS_INDEX: u32 = TOTAL_TS_INDEX + 2;
/// Resolve offset for the segment marks (after the compose pair), 256-aligned like the others.
pub(super) const SEG_TS_OFFSET: u64 = 768;
/// Where the segment marks land in a slot's read buffer (after the compose pair).
pub(super) const SEG_TS_SLOT: u64 = TOTAL_TS_SLOT + 16;
/// How many spans the marks produce: copy+restore, read-back, NV12, preview, encoder feed.
pub const SEGMENTS: usize = 5;

/// The preview pass's own pair. It is deliberately separate from `compose total`: the total also
/// contains the copies/restores and the preview's read-back, so on its own it cannot price the pass.
/// Reported as `preview pass` in the perf log's `GPU per pass`.
///
/// **Laid out after the segment marks**, not beside them: both branches claimed `TOTAL_TS_INDEX + 2`
/// and `TOTAL_TS_SLOT + 16` independently, and a shared index would make one reading silently
/// overwrite the other. Indices and slot offsets are derived from `SEG_*` so the two can never
/// collide again.
pub(super) const PREVIEW_TS_INDEX: u32 = SEG_TS_INDEX + SEGMENTS as u32;
/// 256-aligned resolve offset for the preview pair (after the segment marks).
pub(super) const PREVIEW_TS_OFFSET: u64 = SEG_TS_OFFSET + 256;
/// Where the preview pair lands in a slot's read buffer (after the segment marks).
pub(super) const PREVIEW_TS_SLOT: u64 = SEG_TS_SLOT + 8 * SEGMENTS as u64;

/// Timestamp queries for a preview target's side render: two queries, one resolve, one read buffer
/// mapped one frame late.
pub(super) struct SideTiming {
    pub(super) queries: wgpu::QuerySet,
    pub(super) resolve: wgpu::Buffer,
    pub(super) read: wgpu::Buffer,
    pub(super) done: Arc<AtomicUsize>,
    pub(super) mapped: bool,
    pub(super) period: f32,
}

impl SideTiming {
    pub(super) fn new(device: &wgpu::Device, period: f32) -> Self {
        let queries = device.create_query_set(&wgpu::QuerySetDescriptor {
            label: Some("preview pass time"),
            ty: wgpu::QueryType::Timestamp,
            count: 2,
        });
        let resolve = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("preview ts resolve"),
            size: 16,
            usage: wgpu::BufferUsages::QUERY_RESOLVE | wgpu::BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });
        let read = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("preview ts read"),
            size: 16,
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let done = Arc::new(AtomicUsize::new(0));
        Self {
            queries,
            resolve,
            read,
            done,
            mapped: false,
            period,
        }
    }

    /// Reads the previous side frame's timestamps if the GPU finished them. Never waits.
    pub(super) fn take_ms(&mut self) -> Option<f32> {
        if !self.mapped || self.done.load(Ordering::SeqCst) == 0 {
            return None;
        }
        let mut out = None;
        if let Ok(data) = self.read.slice(..).get_mapped_range() {
            if data.len() >= 16 {
                let t0 = u64::from_le_bytes(data[0..8].try_into().unwrap_or_default());
                let t1 = u64::from_le_bytes(data[8..16].try_into().unwrap_or_default());
                out = (t1 > t0).then(|| (t1 - t0) as f32 * self.period / 1_000_000.0);
            }
        }
        self.read.unmap();
        self.mapped = false;
        self.done.store(0, Ordering::SeqCst);
        out
    }
}

/// The main compositor's timestamp queries: one set around the compositing pass, one resolve buffer,
/// and the query period. Created only when the adapter supports `TIMESTAMP_QUERY`; otherwise there is
/// no timing object and no timestamp work is recorded.
pub(super) struct Timing {
    pub(super) queries: wgpu::QuerySet,
    pub(super) resolve: wgpu::Buffer,
    pub(super) period: f32,
}

/// The measured times of one submission, in milliseconds, handed to the perf log. Each field is
/// `None` when that pass was not timed this frame (see [`Timing::read`]).
pub(super) struct Timings {
    /// The compositing pass (also reported as the last GPU time).
    pub pass: Option<f32>,
    /// The NV12 conversion passes together, when any were timed.
    pub yuv: Option<f32>,
    /// The whole compose submission, when the device can timestamp an encoder.
    pub total: Option<f32>,
    /// The segment spans, when the device can timestamp an encoder.
    pub segs: Option<[f32; SEGMENTS]>,
    /// The preview pass's own time, when it ran timed.
    pub preview: Option<f32>,
}

impl Timing {
    /// Builds the query set and resolve buffer, or `None` when the adapter has no `TIMESTAMP_QUERY`.
    pub(super) fn new(device: &wgpu::Device, period: f32) -> Option<Self> {
        if !device.features().contains(wgpu::Features::TIMESTAMP_QUERY) {
            return None;
        }
        let queries = device.create_query_set(&wgpu::QuerySetDescriptor {
            label: Some("pass time"),
            ty: wgpu::QueryType::Timestamp,
            count: PREVIEW_TS_INDEX + 2,
        });
        let resolve = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("ts resolve"),
            size: PREVIEW_TS_OFFSET + 16,
            usage: wgpu::BufferUsages::QUERY_RESOLVE | wgpu::BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });
        Some(Self {
            queries,
            resolve,
            period,
        })
    }

    /// Turns a slot's mapped read-back bytes into milliseconds. `data` is the whole timestamp buffer,
    /// already mapped; the layout is exactly the one the marks were resolved into. A pass that was
    /// not timed reads as `None` rather than a stale or fabricated number.
    pub(super) fn read(
        &self,
        data: &[u8],
        yuv_timed: u32,
        encoder_timestamps: bool,
        preview_timed: bool,
    ) -> Timings {
        let mut out = Timings {
            pass: None,
            yuv: None,
            total: None,
            segs: None,
            preview: None,
        };
        // A short mapped buffer must read as "not timed", never panic on slice indexing.
        if data.len() < 16 {
            return out;
        }
        let t0 = u64::from_le_bytes(data[0..8].try_into().unwrap_or_default());
        let t1 = u64::from_le_bytes(data[8..16].try_into().unwrap_or_default());
        out.pass = (t1 > t0).then(|| (t1 - t0) as f32 * self.period / 1_000_000.0);
        // The conversion passes are only read if the whole buffer was mapped as asked.
        let n = yuv_timed as usize;
        if n > 0 {
            let mut total = 0u64;
            for k in 0..n {
                let at = 16 + 16 * k;
                if at + 16 > data.len() {
                    break;
                }
                let a = u64::from_le_bytes(data[at..at + 8].try_into().unwrap_or_default());
                let b = u64::from_le_bytes(data[at + 8..at + 16].try_into().unwrap_or_default());
                total += b.saturating_sub(a);
            }
            out.yuv = Some(total as f32 * self.period / 1_000_000.0);
        }
        if encoder_timestamps && TOTAL_TS_SLOT as usize + 16 <= data.len() {
            let at = TOTAL_TS_SLOT as usize;
            let a = u64::from_le_bytes(data[at..at + 8].try_into().unwrap_or_default());
            let b = u64::from_le_bytes(data[at + 8..at + 16].try_into().unwrap_or_default());
            out.total = (b > a).then(|| (b - a) as f32 * self.period / 1_000_000.0);
            // The segment marks, read the same way: copy+restore, read-back, preview, feed. A mark
            // the device did not write reads as zero and the span collapses to 0 rather than a
            // negative.
            let mark = |k: usize| {
                let at = SEG_TS_SLOT as usize + 8 * k;
                if at + 8 > data.len() {
                    return 0;
                }
                u64::from_le_bytes(data[at..at + 8].try_into().unwrap_or_default())
            };
            let to_ms = |from: u64, to: u64| {
                (from > 0 && to > from).then(|| (to - from) as f32 * self.period / 1_000_000.0)
            };
            let mut segs = [0.0f32; SEGMENTS];
            for (k, slot) in segs.iter_mut().enumerate() {
                let from = mark(k);
                let to = if k + 1 < SEGMENTS { mark(k + 1) } else { b };
                *slot = to_ms(from, to).unwrap_or(0.0);
            }
            static DEBUG: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
            if *DEBUG.get_or_init(|| std::env::var_os("FERROUS_SEG_DEBUG").is_some()) {
                let marks: Vec<u64> = (0..SEGMENTS).map(mark).collect();
                log::info!(
                    "seg raw: a={a} b={b} marks={marks:?} period={} segs={segs:?}",
                    self.period
                );
            }
            out.segs = Some(segs);
        }
        if preview_timed && PREVIEW_TS_SLOT as usize + 16 <= data.len() {
            let at = PREVIEW_TS_SLOT as usize;
            let a = u64::from_le_bytes(data[at..at + 8].try_into().unwrap_or_default());
            let b = u64::from_le_bytes(data[at + 8..at + 16].try_into().unwrap_or_default());
            out.preview = (b > a).then(|| (b - a) as f32 * self.period / 1_000_000.0);
        }
        out
    }
}
