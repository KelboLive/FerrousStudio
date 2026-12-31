//! The shell's own GPU cost: a timestamp pair around the egui render pass.
//!
//! The engine times its compositor's passes; the UI pass — egui's meshes drawn into the window —
//! is the shell's, and OS counters attribute it to the app. This probe brackets that pass with two
//! timestamps on the window device and hands the delta to [`ferrous_engine::Engine::report_ui_gpu`],
//! so the perf log's `gpu busy` covers the whole app, not just the canvas and the conversions.
//!
//! The hook is [`egui_wgpu::CallbackTrait`]: `prepare` runs before the egui render pass and gets
//! egui's command encoder (start marker, written outside the pass), `paint` runs inside the pass on
//! the last layer (end marker). No fork of eframe or egui-wgpu is involved. The results are
//! resolved and copied in the next frame's encoder (the pair being resolved is not the pair that
//! frame writes, so the values are final), then mapped and read a frame later. Both slots alternate,
//! so in the steady state one sample per UI frame is read.
//!
//! No timestamp work happens unless a stats consumer is watching (`collecting`): the callback is
//! still added every frame, but `prepare` records nothing and an idle app stays idle.

use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{Arc, Mutex};

use eframe::egui_wgpu::{self, wgpu};

/// The shell's handle. The paint callback is a clone of it, so the state survives the callback
/// being created again every frame.
#[derive(Clone)]
pub struct UiGpuProbe {
    inner: Arc<Mutex<Inner>>,
}

impl UiGpuProbe {
    /// Creates an empty GPU timestamp probe.
    pub fn new() -> Self {
        Self {
            inner: Arc::new(Mutex::new(Inner::default())),
        }
    }

    /// Turns timestamp collection on or off. The shell mirrors `Engine::is_gpu_timestamps` here;
    /// turning it back on drops any sample taken before the gap.
    pub fn set_collecting(&self, on: bool) {
        let mut g = lock(&self.inner);
        if on && !g.collecting {
            g.sample = None;
        }
        g.collecting = on;
    }

    /// The last completed UI-pass sample (milliseconds), once. `None` while not collecting or when
    /// no read completed since the last call (the perf line's `ui` count makes drops visible).
    pub fn take_sample(&self) -> Option<f32> {
        let mut g = lock(&self.inner);
        if !g.collecting {
            return None;
        }
        g.sample.take()
    }

    /// Adds this frame's probe to the last layer, so its `paint` runs at the end of the UI pass.
    pub fn paint(&self, ctx: &eframe::egui::Context) {
        let painter = ctx.layer_painter(eframe::egui::LayerId::new(
            eframe::egui::Order::Debug,
            eframe::egui::Id::new("ferrous.ui_gpu_probe"),
        ));
        painter.add(eframe::egui::Shape::Callback(
            egui_wgpu::Callback::new_paint_callback(ctx.input(|i| i.viewport_rect()), self.clone()),
        ));
    }
}

impl Default for UiGpuProbe {
    fn default() -> Self {
        Self::new()
    }
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

/// Milliseconds between two GPU-clock readings (`period` is nanoseconds per tick).
fn ms_between(a: u64, b: u64, period: f32) -> Option<f32> {
    (b > a).then(|| (b - a) as f32 * period / 1_000_000.0)
}

#[derive(Default)]
struct Inner {
    /// Whether a stats consumer is watching (no GPU work otherwise).
    collecting: bool,
    /// Created on the first `prepare` that has a device; rebuilt if the device changes.
    timing: Option<Timing>,
    /// Why the probe is off, logged once.
    unsupported: Option<&'static str>,
    /// The address of the device the timing resources belong to (a rebuilt window device is a new
    /// `RenderState`, hence a new address).
    device_addr: usize,
    /// The pair (0 or 1) this frame writes, and the pair the pass is painting.
    pair: usize,
    active: Option<usize>,
    slots: [Slot; 2],
    /// The last completed sample, milliseconds.
    sample: Option<f32>,
}

struct Timing {
    qs: wgpu::QuerySet,
    /// One resolve buffer per pair (a 16-byte read-back each).
    resolve: [wgpu::Buffer; 2],
    read: [wgpu::Buffer; 2],
    /// Nanoseconds per timestamp tick.
    period: f32,
}

#[derive(Default)]
struct Slot {
    /// The pair's two timestamps were written and are not resolved yet.
    written: bool,
    state: SlotState,
    /// Set while a `map_async` is outstanding; flips to `MAP_READY` or `MAP_FAILED` when it ends.
    mapped: Option<Arc<AtomicU8>>,
}

/// A `map_async` has not completed yet.
const MAP_PENDING: u8 = 0;
/// The mapping completed; the 16 bytes can be read.
const MAP_READY: u8 = 1;
/// The mapping failed (a lost device, usually); drop the slot rather than wedge it.
const MAP_FAILED: u8 = 2;

#[derive(Default, Clone, Copy, PartialEq, Eq)]
enum SlotState {
    /// The read buffer is free.
    #[default]
    Free,
    /// A resolve+copy into the read buffer is recorded; map it next frame.
    Copying,
    /// The read buffer is being mapped (or is mapped) with last frame's pair.
    Mapping,
}

impl Inner {
    /// The features both markers need: encoder timestamps for the start, pass timestamps for the end.
    const NEEDED: wgpu::Features = wgpu::Features::TIMESTAMP_QUERY
        .union(wgpu::Features::TIMESTAMP_QUERY_INSIDE_ENCODERS)
        .union(wgpu::Features::TIMESTAMP_QUERY_INSIDE_PASSES);

    fn ensure(&mut self, device: &wgpu::Device, queue: &wgpu::Queue) {
        let addr = device as *const wgpu::Device as usize;
        if self.timing.is_some() && self.device_addr == addr {
            return;
        }
        if self.timing.is_some() {
            // A rebuilt device (loss recovery): the old resources belong to it.
            self.timing = None;
            self.slots = Default::default();
            self.active = None;
        }
        if self.unsupported.is_some() {
            return;
        }
        if !device.features().contains(Inner::NEEDED) {
            self.unsupported = Some("device lacks a timestamp-query feature");
            log::info!(
                "UI GPU probe off: {} (the perf log's ui figure will read 0)",
                self.unsupported.unwrap_or_default()
            );
            return;
        }
        let qs = device.create_query_set(&wgpu::QuerySetDescriptor {
            label: Some("ui pass time"),
            ty: wgpu::QueryType::Timestamp,
            count: 4,
        });
        let buffer = |label, usage| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(label),
                size: 16,
                usage,
                mapped_at_creation: false,
            })
        };
        // A resolve destination is a GPU buffer; a read-back is a different usage (MAP_READ may not
        // be combined with QUERY_RESOLVE), so each pair gets both.
        let resolve_usage = wgpu::BufferUsages::QUERY_RESOLVE | wgpu::BufferUsages::COPY_SRC;
        let read_usage = wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ;
        self.timing = Some(Timing {
            qs,
            resolve: [
                buffer("ui ts resolve 0", resolve_usage),
                buffer("ui ts resolve 1", resolve_usage),
            ],
            read: [
                buffer("ui ts read 0", read_usage),
                buffer("ui ts read 1", read_usage),
            ],
            period: queue.get_timestamp_period(),
        });
        self.device_addr = addr;
        self.slots = Default::default();
        self.sample = None;
    }

    /// Advances a slot's read: starts the mapping of a recorded copy, or takes the values.
    fn service(&mut self, device: &wgpu::Device, slot: usize) {
        let Some(t) = self.timing.as_ref() else {
            return;
        };
        match self.slots[slot].state {
            SlotState::Copying => {
                let flag = Arc::new(AtomicU8::new(MAP_PENDING));
                let done = flag.clone();
                t.read[slot]
                    .slice(..)
                    .map_async(wgpu::MapMode::Read, move |r| {
                        done.store(
                            if r.is_ok() { MAP_READY } else { MAP_FAILED },
                            Ordering::Relaxed,
                        );
                    });
                self.slots[slot].mapped = Some(flag);
                self.slots[slot].state = SlotState::Mapping;
            }
            SlotState::Mapping => {
                let _ = device.poll(wgpu::PollType::Poll);
                let status = self.slots[slot]
                    .mapped
                    .as_ref()
                    .map_or(MAP_PENDING, |f| f.load(Ordering::Relaxed));
                if status == MAP_PENDING {
                    return;
                }
                let mut ms = None;
                if status == MAP_READY {
                    if let Ok(data) = t.read[slot].slice(..).get_mapped_range() {
                        let a = u64::from_le_bytes(data[0..8].try_into().unwrap_or_default());
                        let b = u64::from_le_bytes(data[8..16].try_into().unwrap_or_default());
                        ms = ms_between(a, b, t.period);
                    }
                }
                t.read[slot].unmap();
                self.slots[slot].mapped = None;
                self.slots[slot].state = SlotState::Free;
                if let Some(ms) = ms {
                    self.sample = Some(ms);
                }
            }
            SlotState::Free => {}
        }
    }
}

impl egui_wgpu::CallbackTrait for UiGpuProbe {
    fn prepare(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        _screen_descriptor: &egui_wgpu::ScreenDescriptor,
        egui_encoder: &mut wgpu::CommandEncoder,
        _callback_resources: &mut egui_wgpu::CallbackResources,
    ) -> Vec<wgpu::CommandBuffer> {
        let mut g = lock(&self.inner);
        g.ensure(device, queue);
        if g.timing.is_none() {
            return Vec::new();
        }
        let p = g.pair;
        let other = 1 - p;

        // Always drain: a copy recorded before the probe was switched off must finish and free its
        // buffer, or the state machine wedges.
        g.service(device, p);
        g.service(device, other);
        if !g.collecting {
            g.slots[0].written = false;
            g.slots[1].written = false;
            g.active = None;
            return Vec::new();
        }

        let Some(t) = g.timing.as_ref() else {
            return Vec::new();
        };
        // Clone the handles (they are cheap) so the slots can be updated below.
        let qs = t.qs.clone();
        let resolve = t.resolve[other].clone();
        let read = t.read[other].clone();

        // Resolve the pair written last frame. The pair resolved here is not the pair this frame
        // writes, so its timestamps are final; the copy executes at this frame's submit and is read
        // next frame.
        if g.slots[other].written && g.slots[other].state == SlotState::Free {
            let base = 2 * other as u32;
            egui_encoder.resolve_query_set(&qs, base..base + 2, &resolve, 0);
            egui_encoder.copy_buffer_to_buffer(&resolve, 0, &read, 0, 16);
            g.slots[other].written = false;
            g.slots[other].state = SlotState::Copying;
        }

        // Start marker: written on egui's encoder before the pass, so it is the pass's start time.
        egui_encoder.write_timestamp(&qs, 2 * p as u32);
        g.slots[p].written = true;
        g.active = Some(p);
        g.pair = other;
        Vec::new()
    }

    fn paint(
        &self,
        _info: eframe::egui::PaintCallbackInfo,
        render_pass: &mut wgpu::RenderPass<'static>,
        _callback_resources: &egui_wgpu::CallbackResources,
    ) {
        let mut g = lock(&self.inner);
        let Some(p) = g.active.take() else {
            return;
        };
        if let Some(t) = g.timing.as_ref() {
            render_pass.write_timestamp(&t.qs, 2 * p as u32 + 1);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::ms_between;

    #[test]
    fn a_timestamp_delta_is_milliseconds() {
        // A 1 ns period: 1_000_000 ticks is one millisecond.
        assert_eq!(ms_between(0, 1_000_000, 1.0), Some(1.0));
        // Timestamps that did not advance (the pass never ran, or a stale pair) are not a sample.
        assert_eq!(ms_between(5, 5, 1.0), None);
        assert_eq!(ms_between(9, 4, 1.0), None);
        // D3D12 reports a fraction of a nanosecond per tick.
        let ms = ms_between(0, 10_000_000, 0.5).unwrap_or_default();
        assert!((ms - 5.0).abs() < 0.001, "{ms}");
    }
}
