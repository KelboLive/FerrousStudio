//! A shared NVENC session for outputs with identical encoding settings (Windows).
//!
//! [`SessionGroup`] owns exactly one [`GpuEncoder`] and exposes:
//!
//! * the render-thread feeding calls (`begin`, `submitted`, `feed`, `tick`) — one call per frame
//!   for the whole session, not per output;
//! * [`SessionGroup::attach_consumer`], which gives an output a [`Consumer`] with its own bounded
//!   packet queue, and [`Consumer::detach`], which leaves the group;
//! * [`crate::share::SessionRegistry`], a map from [`crate::share::ConfigHash`] to live groups so a second output with the same
//!   sleeping settings joins instead of opening another session.
//!
//! Since B1 the session does not own the picture it encodes: [`SessionGroup::new_on_ring`] builds
//! it on a group's shared conversion ring, so every session of a group reads the same NV12
//! textures and the group runs one BGRA→NV12 conversion per frame. The lifetime protocol between
//! the conversion thread and the sessions is documented in [`crate::fabric`].
//!
//! ## Ownership and threading
//!
//! * The render thread owns the group (it is created from the compositor's D3D12 device) and calls
//!   `begin`/`submitted`/`tick`. `begin` returns a BGRA canvas slot; the render thread copies into
//!   it once for the group and then calls `submitted`, which queues the group's one conversion and
//!   tells this session to encode the converted frame.
//! * The conversion thread (owned by the ring) waits for the ready fence, blits into the shared
//!   NV12 slot and signals `resolved`.
//! * The encoder thread calls the fan-out sink inside [`GpuEncoder`], which only appends to bounded
//!   consumer queues. It never waits for a muxer.
//! * Each output has a [`Consumer`] drained on its own thread. `detach` may run on any control
//!   thread; it asks the encoder to stop asynchronously when the last consumer leaves and does not
//!   join the encoder thread. The session is closed when the worker exits (or by `shutdown`/`Drop`,
//!   which join and therefore must not run on the render hot path).
//! * The registry is meant to live next to the compositor, on the render thread; `acquire` creates a
//!   session when needed and is control-path work.

use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};

use parking_lot::Mutex;
use windows::Win32::Graphics::Direct3D12::{ID3D12Device, ID3D12Fence, ID3D12Resource};

use crate::encoder::{GpuEncoder, Pending};
use crate::fabric::{ConversionKey, Conversions};
use crate::share::{
    AttachError, AttachOptions, ConfigHash, Consumer, ConsumerHub, GroupMeta, SessionControl,
};
use crate::{Config, Sink, Stats};

/// Options for a shared group.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct GroupOptions {
    /// How long to keep the session after the last consumer detaches, so a quick re-attach (for
    /// example a recording restarted while streaming) can reuse it. `None` closes immediately.
    pub idle_grace: Option<Duration>,
}

/// The session's control half, shared with the fan-out hub through a weak reference.
struct EncoderControl {
    encoder: Mutex<Option<GpuEncoder>>,
}

impl EncoderControl {
    fn with<R>(&self, f: impl FnOnce(&mut GpuEncoder) -> R) -> Option<R> {
        self.encoder.lock().as_mut().map(f)
    }

    fn shutdown(&self) {
        if let Some(mut encoder) = self.encoder.lock().take() {
            encoder.shutdown();
        }
    }
}

impl SessionControl for EncoderControl {
    fn stop_async(&self) {
        if let Some(encoder) = self.encoder.lock().as_mut() {
            encoder.stop_async();
        }
    }

    fn force_keyframe(&self) {
        if let Some(encoder) = self.encoder.lock().as_mut() {
            encoder.force_keyframe();
        }
    }

    fn is_alive(&self) -> bool {
        self.encoder
            .lock()
            .as_ref()
            .is_some_and(GpuEncoder::is_alive)
    }
}

/// One NVENC session shared by one or more outputs.
///
/// Create it once, attach every compatible output, and feed it once per frame. It closes when the
/// last consumer detaches (or after [`GroupOptions::idle_grace`]), when the encoder fails, or when
/// the group is dropped.
pub struct SessionGroup {
    config: Config,
    hash: ConfigHash,
    hub: Arc<ConsumerHub>,
    control: Arc<EncoderControl>,
    /// The group's shared conversion ring. A private ring for the single-session constructor.
    ring: Arc<Conversions>,
}

impl SessionGroup {
    /// Opens a session with its own private conversion ring (the single-session path).
    ///
    /// # Safety
    /// `d3d12` must be the compositor's live device, as for [`GpuEncoder::new`].
    pub unsafe fn new(
        d3d12: &ID3D12Device,
        config: Config,
        hold_static: bool,
        options: GroupOptions,
    ) -> anyhow::Result<Self> {
        let key = ConversionKey::nv12(config.input, config.output);
        let ring = Conversions::new(d3d12, key, config.fps, config.input_pool_size())?;
        Self::new_on_ring(ring, config, hold_static, options)
    }

    /// Opens a session that reads a group's existing conversion ring (B1).
    ///
    /// Every session built on the same ring registers the ring's NV12 textures, so the group runs
    /// one BGRA→NV12 conversion per frame instead of one per session. The ring must be for this
    /// config's input/output size and colour.
    pub fn new_on_ring(
        ring: Arc<Conversions>,
        config: Config,
        hold_static: bool,
        options: GroupOptions,
    ) -> anyhow::Result<Self> {
        let hash = ConfigHash::of(&config);
        let hub = Arc::new(ConsumerHub::new(config.clone(), options.idle_grace));
        let sink_hub = Arc::clone(&hub);
        let sink: Sink = Box::new(move |packet| sink_hub.publish(packet));
        let encoder =
            GpuEncoder::new_on_ring(Arc::clone(&ring), config.clone(), sink, hold_static)?;
        let control = Arc::new(EncoderControl {
            encoder: Mutex::new(Some(encoder)),
        });
        let control_dyn: Arc<dyn SessionControl> = Arc::clone(&control) as Arc<dyn SessionControl>;
        let weak: Weak<dyn SessionControl> = Arc::downgrade(&control_dyn);
        drop(control_dyn);
        hub.set_control(weak);
        Ok(Self {
            config,
            hash,
            hub,
            control,
            ring,
        })
    }

    /// The conversion ring the group's sessions share.
    pub fn ring(&self) -> &Arc<Conversions> {
        &self.ring
    }

    /// The config the session was created with. Consumers may only differ in per-consumer fields
    /// (and the keyframe cadence must match; see [`AttachError`]).
    pub fn config(&self) -> &Config {
        &self.config
    }

    /// Stable hash of the session's config, used as a registry key.
    pub fn config_hash(&self) -> ConfigHash {
        self.hash
    }

    /// Attach one output to this session. The returned consumer has its own bounded queue.
    pub fn attach_consumer(
        &self,
        config: &Config,
        options: AttachOptions,
    ) -> Result<Consumer, AttachError> {
        self.hub.attach(config, options)
    }

    /// Attach an output whose encoding config is the session's config, with the given queue options.
    pub fn attach(&self, options: AttachOptions) -> Result<Consumer, AttachError> {
        self.hub.attach(&self.config, options)
    }

    /// Waits until this session's NVENC session is open, on the caller's thread (a start path),
    /// never a render thread (E5). A session that is still opening returns when it does; a failed
    /// open returns the driver's message, including the session-limit sentence.
    pub fn wait_ready(&self, bound: Duration) -> anyhow::Result<()> {
        match self.control.with(|e| e.wait_open(bound)) {
            Some(result) => result,
            None => anyhow::bail!("the GPU encoder session ended before it opened"),
        }
    }

    /// Number of consumers attached to this session.
    pub fn consumer_count(&self) -> usize {
        self.hub.consumer_count()
    }

    /// The shared canvas slots, copied out for the renderer to wrap and copy into. Cache them at
    /// group creation; they never change for a group.
    pub fn slot_resources(&self) -> Option<Vec<ID3D12Resource>> {
        Some(self.ring.bg_resources())
    }

    /// The fence the renderer's queue must signal (with [`Pending::value`]) after its copy.
    pub fn ready_fence(&self) -> Option<ID3D12Fence> {
        Some(self.ring.ready_fence())
    }

    /// The render-thread half of [`GpuEncoder::begin`], for the whole group.
    pub fn begin(&self) -> Option<Pending> {
        self.control.with(GpuEncoder::begin).flatten()
    }

    /// The render-thread half of [`GpuEncoder::submitted`], for the whole group.
    ///
    /// Returns whether the session accepted the frame. The render thread converts only when every
    /// live session of the group accepted it, and discards it otherwise.
    pub fn submitted(&self, pending: Pending, pts: u64) -> bool {
        self.control
            .with(|e| e.submitted(pending, pts))
            .unwrap_or(false)
    }

    /// Feed a frame the group's conversion was queued for.
    ///
    /// Returns whether this session accepted it (`false` on a full queue or a stopped encoder).
    pub fn feed(&self, value: u64, pts: u64) -> bool {
        self.control.with(|e| e.feed(value, pts)).unwrap_or(false)
    }

    /// Repeats/holds the last picture and closes an idle group whose grace has expired.
    pub fn tick(&self, pts: u64) {
        self.control.with(|e| e.tick(pts));
        if self.hub.expire_idle(Instant::now()) {
            // `expire_idle` already asked the hub's control to stop; this is the same call, kept
            // explicit so the lifetime is obvious at the call site.
            self.control.stop_async();
        }
    }

    /// Asks the encoder for a keyframe at the next picture.
    pub fn force_keyframe(&self) {
        self.control.force_keyframe();
    }

    /// Whether the session is still usable.
    pub fn is_alive(&self) -> bool {
        !self.hub.is_closed() && self.control.is_alive()
    }

    /// Live stats for this session, if it has started.
    pub fn stats(&self) -> Option<Arc<Stats>> {
        self.control.with(|e| Arc::clone(&e.stats))
    }

    /// Stops and joins the encoder thread. Idempotent. Do not call from the render hot path.
    pub fn shutdown(&self) {
        self.hub.close_all();
        self.control.shutdown();
    }
}

impl GroupMeta for SessionGroup {
    fn config_hash(&self) -> ConfigHash {
        self.hash
    }

    fn keyframe_interval_frames(&self) -> u32 {
        self.config.keyframe_interval_frames
    }

    fn is_alive(&self) -> bool {
        SessionGroup::is_alive(self)
    }

    fn consumer_count(&self) -> usize {
        self.hub.consumer_count()
    }
}

impl Drop for SessionGroup {
    fn drop(&mut self) {
        self.shutdown();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::share::OverflowPolicy;
    use crate::{Codec, Rate};
    use std::collections::BTreeMap;
    use std::mem::ManuallyDrop;
    use std::thread;
    use windows::core::Interface;
    use windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_11_0;
    use windows::Win32::Graphics::Direct3D12::*;

    /// Clears each encoder canvas slot on the compositor's D3D12 device and signals the group's
    /// ready fence, exactly the handshake `feed_encoders` performs with a wgpu copy.
    struct Feeder {
        queue: ID3D12CommandQueue,
        allocator: ID3D12CommandAllocator,
        list: ID3D12GraphicsCommandList,
        heap: ID3D12DescriptorHeap,
        rtv_step: u32,
        done: ID3D12Fence,
        done_value: u64,
        ready: ID3D12Fence,
        slots: Vec<ID3D12Resource>,
    }

    impl Feeder {
        unsafe fn new(device: &ID3D12Device, group: &SessionGroup) -> anyhow::Result<Self> {
            let slots = group
                .slot_resources()
                .ok_or_else(|| anyhow::anyhow!("no live encoder slot resources"))?;
            let ready = group
                .ready_fence()
                .ok_or_else(|| anyhow::anyhow!("no live encoder ready fence"))?;
            Self::with(device, slots, ready)
        }

        unsafe fn with(
            device: &ID3D12Device,
            slots: Vec<ID3D12Resource>,
            ready: ID3D12Fence,
        ) -> anyhow::Result<Self> {
            let queue: ID3D12CommandQueue =
                device.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC {
                    Type: D3D12_COMMAND_LIST_TYPE_DIRECT,
                    Priority: 0,
                    Flags: D3D12_COMMAND_QUEUE_FLAG_NONE,
                    NodeMask: 0,
                })?;
            let allocator: ID3D12CommandAllocator =
                device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT)?;
            let list: ID3D12GraphicsCommandList = device.CreateCommandList(
                0,
                D3D12_COMMAND_LIST_TYPE_DIRECT,
                &allocator,
                None::<&ID3D12PipelineState>,
            )?;
            // A freshly created list is open; close it so `clear` can reset the allocator.
            list.Close()?;
            let heap: ID3D12DescriptorHeap =
                device.CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                    Type: D3D12_DESCRIPTOR_HEAP_TYPE_RTV,
                    NumDescriptors: slots.len() as u32,
                    Flags: D3D12_DESCRIPTOR_HEAP_FLAG_NONE,
                    NodeMask: 0,
                })?;
            let rtv_step = device.GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_RTV);
            let base = heap.GetCPUDescriptorHandleForHeapStart();
            for (i, slot) in slots.iter().enumerate() {
                let handle = D3D12_CPU_DESCRIPTOR_HANDLE {
                    ptr: base.ptr + i * rtv_step as usize,
                };
                device.CreateRenderTargetView(slot, None, handle);
            }
            let done: ID3D12Fence = device.CreateFence(0, D3D12_FENCE_FLAG_NONE)?;
            Ok(Self {
                queue,
                allocator,
                list,
                heap,
                rtv_step,
                done,
                done_value: 0,
                ready,
                slots,
            })
        }

        unsafe fn clear(&mut self, slot: usize, ready_value: u64, pts: u64) -> anyhow::Result<()> {
            // The previous command list must be finished before its allocator is reset.
            wait_fence(&self.done, self.done_value);
            self.allocator.Reset()?;
            self.list.Reset(&self.allocator, None)?;
            let resource = &self.slots[slot];
            let to_rt = transition(
                resource,
                D3D12_RESOURCE_STATE_COMMON,
                D3D12_RESOURCE_STATE_RENDER_TARGET,
            );
            self.list.ResourceBarrier(&[to_rt]);
            let handle = D3D12_CPU_DESCRIPTOR_HANDLE {
                ptr: self.heap.GetCPUDescriptorHandleForHeapStart().ptr
                    + slot * self.rtv_step as usize,
            };
            self.list.OMSetRenderTargets(1, Some(&handle), false, None);
            let shade = (pts % 16) as f32 / 16.0;
            self.list
                .ClearRenderTargetView(handle, &[shade, 0.25, 0.75, 1.0], None);
            let to_common = transition(
                resource,
                D3D12_RESOURCE_STATE_RENDER_TARGET,
                D3D12_RESOURCE_STATE_COMMON,
            );
            self.list.ResourceBarrier(&[to_common]);
            self.list.Close()?;
            let cmd: ID3D12CommandList = self.list.cast()?;
            self.queue.ExecuteCommandLists(&[Some(cmd)]);
            self.done_value += 1;
            self.queue.Signal(&self.done, self.done_value)?;
            // Ordered after the clear on this queue: the encoder thread may now read the slot.
            self.queue.Signal(&self.ready, ready_value)?;
            Ok(())
        }
    }

    fn transition(
        resource: &ID3D12Resource,
        before: D3D12_RESOURCE_STATES,
        after: D3D12_RESOURCE_STATES,
    ) -> D3D12_RESOURCE_BARRIER {
        D3D12_RESOURCE_BARRIER {
            Type: D3D12_RESOURCE_BARRIER_TYPE_TRANSITION,
            Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
            Anonymous: D3D12_RESOURCE_BARRIER_0 {
                Transition: ManuallyDrop::new(D3D12_RESOURCE_TRANSITION_BARRIER {
                    // The barrier is short-lived; this reference is deliberately not released in
                    // the probe.
                    pResource: ManuallyDrop::new(Some(resource.clone())),
                    Subresource: D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES,
                    StateBefore: before,
                    StateAfter: after,
                }),
            },
        }
    }

    fn wait_fence(fence: &ID3D12Fence, value: u64) {
        let deadline = Instant::now() + Duration::from_secs(2);
        while unsafe { fence.GetCompletedValue() } < value {
            assert!(Instant::now() < deadline, "D3D12 fence timed out");
            thread::yield_now();
            thread::sleep(Duration::from_millis(1));
        }
    }

    fn drain(consumer: &Consumer, map: &mut BTreeMap<u64, Vec<u8>>) {
        while let Some(packet) = consumer.try_recv() {
            map.insert(packet.pts, packet.data().to_vec());
        }
    }

    fn feed(
        group: &SessionGroup,
        feeder: &mut Feeder,
        start: u64,
        count: u64,
        sinks: &mut [(&Consumer, &mut BTreeMap<u64, Vec<u8>>)],
    ) -> u64 {
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut pts = start;
        while pts < start + count {
            assert!(Instant::now() < deadline, "timed out feeding frames");
            if let Some(pending) = group.begin() {
                // SAFETY: the D3D12 device and the group's slots/fence are live.
                unsafe { feeder.clear(pending.slot, pending.value, pts) }
                    .expect("clear canvas slot");
                group.submitted(pending, pts);
                pts += 1;
            } else {
                thread::sleep(Duration::from_millis(2));
            }
            for (consumer, map) in sinks.iter_mut() {
                drain(consumer, map);
            }
        }
        // Give the worker a moment to collect the last pictures.
        let settle = Instant::now() + Duration::from_secs(3);
        while Instant::now() < settle && sinks.iter().any(|(_, map)| map.is_empty()) {
            for (consumer, map) in sinks.iter_mut() {
                drain(consumer, map);
            }
            thread::sleep(Duration::from_millis(5));
        }
        pts
    }

    /// Installs a tiny stdout logger for the hardware probes, so the once-per-session profile line
    /// and the first-packet latency are visible with `--nocapture`. Process-wide, installed once.
    fn install_logging() {
        struct Stdout;
        impl log::Log for Stdout {
            fn enabled(&self, meta: &log::Metadata<'_>) -> bool {
                meta.level() <= log::Level::Info
            }

            fn log(&self, record: &log::Record<'_>) {
                println!("[{}] {}", record.level(), record.args());
            }

            fn flush(&self) {}
        }
        static LOGGER: Stdout = Stdout;
        let _ = log::set_logger(&LOGGER);
        log::set_max_level(log::LevelFilter::Info);
    }

    /// One real NVENC session, two consumers, identical packets, then one detaches. Ignored by
    /// default because it needs an NVIDIA GPU; run with
    /// `cargo test -p ferrous-nvenc hardware_probe -- --ignored --nocapture`.
    ///
    /// The config is built with the live profile (P2-1); two outputs with the *same* profile are one
    /// session and one conversion, which is the "identical profiles" half of P2-1.
    #[test]
    #[ignore = "needs an NVIDIA GPU and a D3D12 device"]
    fn hardware_probe_shared_session_two_consumers() {
        install_logging();
        let config = Config {
            codec: Codec::H264,
            input: (320, 240),
            output: (320, 240),
            fps: 30,
            rate: Rate::Cbr(1000),
            preset: 5,
            keyframe_interval_frames: 30,
            lookahead: false,
            multipass: false,
            bframes: 0,
            b_ref: false,
        }
        .live_defaults();
        // SAFETY: a D3D12 device is created below and outlives the group.
        unsafe {
            let mut device: Option<ID3D12Device> = None;
            D3D12CreateDevice(None, D3D_FEATURE_LEVEL_11_0, &mut device).expect("a D3D12 device");
            let device = device.expect("a D3D12 device");
            let group = SessionGroup::new(&device, config.clone(), false, GroupOptions::default())
                .expect("NVENC session");
            assert_eq!(group.config_hash(), ConfigHash::of(&config));
            assert_eq!(group.config().profile_label(), "live");
            let a = group
                .attach_consumer(
                    &config,
                    AttachOptions::new()
                        .with_queue_capacity(64)
                        .with_overflow(OverflowPolicy::DropOldest),
                )
                .expect("first consumer");
            let b = group
                .attach_consumer(
                    &config,
                    AttachOptions::new()
                        .with_queue_capacity(64)
                        .with_overflow(OverflowPolicy::DropOldest),
                )
                .expect("second consumer");
            assert_eq!(group.consumer_count(), 2);

            let mut feeder = Feeder::new(&device, &group).expect("D3D12 feeder");
            let mut pa = BTreeMap::new();
            let mut pb = BTreeMap::new();
            let end = feed(
                &group,
                &mut feeder,
                0,
                20,
                &mut [(&a, &mut pa), (&b, &mut pb)],
            );
            let common = pa
                .keys()
                .find(|pts| pb.contains_key(pts))
                .copied()
                .expect("both consumers received a packet");
            assert_eq!(pa[&common], pb[&common], "fan-out must be byte-identical");
            let stats = group.stats().expect("stats");
            let frames = stats.frames.load(std::sync::atomic::Ordering::Relaxed);
            let bytes = stats.bytes.load(std::sync::atomic::Ordering::Relaxed);
            assert!(frames > 0);
            println!(
                "probe: one session, {} consumers, {} frames / {} bytes; {} packets each, first common pts {} ({} B) identical",
                group.consumer_count(),
                frames,
                bytes,
                pa.len(),
                common,
                pa[&common].len(),
            );

            let before = b.received();
            a.detach();
            assert_eq!(group.consumer_count(), 1);
            let next = feed(&group, &mut feeder, end, 10, &mut [(&b, &mut pb)]);
            assert!(
                b.received() > before,
                "the remaining consumer keeps receiving"
            );
            assert!(
                pb.keys().any(|pts| *pts >= end),
                "new packets after the other consumer detached"
            );
            assert!(next > end);
            assert!(group.is_alive());
            println!(
                "probe: first consumer detached; second still received {} more packet(s), session alive",
                b.received() - before
            );

            b.detach();
            assert_eq!(group.consumer_count(), 0);
            group.shutdown();
            assert!(!group.is_alive());
        }
    }

    /// Measures the first packet for the recording and live profiles on a real GPU, so the latency
    /// cost of look-ahead is visible instead of assumed. Run with
    /// `cargo test -p ferrous-nvenc hardware_probe_target_defaults -- --ignored --nocapture`.
    #[test]
    #[ignore = "needs an NVIDIA GPU and a D3D12 device"]
    fn hardware_probe_target_defaults_first_packet_latency() {
        use crate::Sink;
        use crossbeam_channel::unbounded;

        install_logging();
        let base = Config {
            codec: Codec::H264,
            input: (640, 360),
            output: (640, 360),
            fps: 60,
            rate: Rate::Cbr(2000),
            preset: 5,
            keyframe_interval_frames: 120,
            lookahead: false,
            multipass: false,
            bframes: 2,
            b_ref: false,
        };

        // SAFETY: a D3D12 device is created below and outlives every encoder and feeder.
        unsafe {
            let mut device: Option<ID3D12Device> = None;
            D3D12CreateDevice(None, D3D_FEATURE_LEVEL_11_0, &mut device).expect("a D3D12 device");
            let device = device.expect("a D3D12 device");

            for (name, config) in [
                ("recording", base.clone().recording_defaults()),
                ("live", base.clone().live_defaults()),
            ] {
                let (tx, rx) = unbounded::<u64>();
                let sink: Sink = Box::new(move |p| tx.send(p.pts).is_ok());
                let mut encoder =
                    GpuEncoder::new(&device, config.clone(), sink, false).expect("NVENC session");
                let mut feeder = Feeder::with(
                    &device,
                    encoder.slot_resources().to_vec(),
                    encoder.ready_fence().clone(),
                )
                .expect("D3D12 feeder");
                let settings = config.latency_settings();
                let started = Instant::now();
                let deadline = started + Duration::from_secs(10);
                let mut pts = 0u64;
                let mut first = None;
                let mut first_submitted = 0u64;
                while first.is_none() {
                    assert!(
                        Instant::now() < deadline,
                        "timed out waiting for the first {name} packet"
                    );
                    if let Some(pending) = encoder.begin() {
                        feeder
                            .clear(pending.slot, pending.value, pts)
                            .expect("clear canvas slot");
                        encoder.submitted(pending, pts);
                        pts += 1;
                    } else {
                        thread::sleep(Duration::from_millis(1));
                    }
                    if let Ok(first_pts) = rx.try_recv() {
                        first = Some((first_pts, started.elapsed()));
                        first_submitted = pts;
                    }
                }
                let (first_pts, elapsed) = first.expect("a first packet");
                // Let the B-frame/reorder ring fill normally before shutting down; a probe that
                // stops after one packet can leave NVENC's EOS flush waiting for more input.
                for _ in 0..30 {
                    let deadline = Instant::now() + Duration::from_secs(2);
                    let Some(pending) = encoder.begin() else {
                        thread::sleep(Duration::from_millis(1));
                        assert!(
                            Instant::now() < deadline,
                            "encoder stopped accepting frames"
                        );
                        continue;
                    };
                    feeder
                        .clear(pending.slot, pending.value, pts)
                        .expect("clear canvas slot");
                    encoder.submitted(pending, pts);
                    pts += 1;
                }
                println!(
                    "probe: {name} profile [{settings}] first packet after {first_submitted} submitted frame(s), pts {first_pts}, {elapsed:?} ({pts} submitted in total)"
                );

                encoder.stop_async();
                let deadline = Instant::now() + Duration::from_secs(10);
                while encoder.is_alive() && Instant::now() < deadline {
                    thread::sleep(Duration::from_millis(5));
                }
                if encoder.is_alive() {
                    // The probe has its numbers; do not let a driver-side flush hang the test run.
                    println!("probe: {name} worker still flushing after 10 s; leaving it to process exit");
                    std::mem::forget(encoder);
                } else {
                    encoder.shutdown();
                }
            }
        }
    }

    /// E11 on hardware: the keyframe interval the settings ask for is the keyframe interval the
    /// bitstream has. `keyframe_interval_frames = 120` at 60 fps must be an IDR every 120 frames
    /// (2.000 s), not a rounding of it. The session's own "applied" line (logged by this test's
    /// `install_logging`) prints the rest of the values NVENC received. Run with
    /// `cargo test -p ferrous-nvenc hardware_probe_keyframe_cadence -- --ignored --nocapture`.
    #[test]
    #[ignore = "needs an NVIDIA GPU and a D3D12 device"]
    fn hardware_probe_keyframe_cadence_is_the_applied_gop() {
        use crate::Sink;
        use crossbeam_channel::unbounded;

        install_logging();
        // The live profile: no look-ahead, so NVENC cannot insert adaptive I-frames at scene cuts and
        // the cadence is exactly `gopLength`.
        let config = Config {
            codec: Codec::H264,
            input: (640, 360),
            output: (640, 360),
            fps: 60,
            rate: Rate::Cbr(2000),
            preset: 5,
            keyframe_interval_frames: 120,
            lookahead: false,
            multipass: false,
            bframes: 2,
            b_ref: false,
        }
        .live_defaults();

        // SAFETY: a D3D12 device is created below and outlives the encoder and feeder.
        unsafe {
            let mut device: Option<ID3D12Device> = None;
            D3D12CreateDevice(None, D3D_FEATURE_LEVEL_11_0, &mut device).expect("a D3D12 device");
            let device = device.expect("a D3D12 device");
            let (tx, rx) = unbounded::<(u64, bool)>();
            let sink: Sink = Box::new(move |p| tx.send((p.pts, p.keyframe)).is_ok());
            let mut encoder =
                GpuEncoder::new(&device, config.clone(), sink, false).expect("NVENC session");
            let mut feeder = Feeder::with(
                &device,
                encoder.slot_resources().to_vec(),
                encoder.ready_fence().clone(),
            )
            .expect("D3D12 feeder");
            let frames = 400u64;
            let deadline = Instant::now() + Duration::from_secs(20);
            let mut pts = 0u64;
            while pts < frames {
                assert!(Instant::now() < deadline, "timed out feeding 400 frames");
                let Some(pending) = encoder.begin() else {
                    thread::sleep(Duration::from_millis(1));
                    continue;
                };
                feeder
                    .clear(pending.slot, pending.value, pts)
                    .expect("clear canvas slot");
                encoder.submitted(pending, pts);
                pts += 1;
            }
            encoder.stop_async();
            let collect_until = Instant::now() + Duration::from_secs(10);
            let mut keyframes = Vec::new();
            let mut packets = 0usize;
            while Instant::now() < collect_until {
                match rx.try_recv() {
                    Ok((p, true)) => {
                        keyframes.push(p);
                        packets += 1;
                    }
                    Ok((_, false)) => packets += 1,
                    Err(_) if !encoder.is_alive() => break,
                    Err(_) => thread::sleep(Duration::from_millis(2)),
                }
            }
            println!(
                "probe: {} packets, IDR at {:?} (every {} frame(s) = {:.3} s)",
                packets,
                &keyframes[..keyframes.len().min(5)],
                120,
                120.0 / 60.0
            );
            assert!(packets >= 300, "only {packets} packets");
            assert_eq!(keyframes.first(), Some(&0), "the first picture is an IDR");
            assert!(
                keyframes.len() >= 3,
                "expected IDRs at 0, 120 and 240; got {keyframes:?}"
            );
            let gaps: Vec<u64> = keyframes.windows(2).map(|w| w[1] - w[0]).collect();
            assert!(
                gaps.iter().all(|g| *g == 120),
                "the applied GOP must be 120 frames: {keyframes:?}"
            );
            if encoder.is_alive() {
                std::mem::forget(encoder);
            } else {
                encoder.shutdown();
            }
        }
    }

    /// P2-1 on hardware: the stream and record profiles differ, so they open **two sessions on one
    /// conversion group** — the group still runs exactly one BGRA→NV12 blit per frame (B1). The
    /// "identical profiles → one session" half is
    /// `hardware_probe_shared_session_two_consumers`. Run with
    /// `cargo test -p ferrous-nvenc hardware_probe_profiles_share_one_conversion -- --ignored --nocapture`.
    #[test]
    #[ignore = "needs an NVIDIA GPU and a D3D12 device"]
    fn hardware_probe_profiles_share_one_conversion_two_sessions() {
        use crate::fabric::{ConversionKey, Conversions};

        install_logging();
        let base = Config {
            codec: Codec::H264,
            input: (640, 360),
            output: (640, 360),
            fps: 30,
            rate: Rate::Cbr(2000),
            preset: 5,
            keyframe_interval_frames: 60,
            lookahead: false,
            multipass: false,
            bframes: 2,
            b_ref: false,
        };
        // The product split: a live stream does not look ahead or multipass, a recording does.
        let live = base.clone().live_defaults();
        let record = base.clone().recording_defaults();
        let frames = 20u64;

        // SAFETY: a D3D12 device is created below and outlives the ring and both sessions.
        unsafe {
            let mut device: Option<ID3D12Device> = None;
            D3D12CreateDevice(None, D3D_FEATURE_LEVEL_11_0, &mut device).expect("a D3D12 device");
            let device = device.expect("a D3D12 device");

            // One conversion group for this picture size; both sessions read its NV12 ring.
            let ring = Conversions::new(
                &device,
                ConversionKey::nv12(record.input, record.output),
                record.fps,
                record.input_pool_size(),
            )
            .expect("conversion ring");
            let stream = SessionGroup::new_on_ring(
                Arc::clone(&ring),
                live.clone(),
                false,
                GroupOptions::default(),
            )
            .expect("stream session");
            let recording = SessionGroup::new_on_ring(
                Arc::clone(&ring),
                record.clone(),
                false,
                GroupOptions::default(),
            )
            .expect("record session");

            assert_ne!(
                stream.config_hash(),
                recording.config_hash(),
                "different target profiles must open different sessions"
            );
            assert!(
                Arc::ptr_eq(stream.ring(), &ring) && Arc::ptr_eq(recording.ring(), &ring),
                "both sessions must read the same conversion ring"
            );
            assert_eq!(stream.config().profile_label(), "live");
            assert_eq!(recording.config().profile_label(), "record");
            // E5: both sessions open on their own encoder threads. The probe waits for them here
            // (the start path does the same) so the first frame it feeds is one both encode; the
            // ring's final depth assertion below also assumes both have claimed by then.
            stream
                .wait_ready(Duration::from_secs(10))
                .expect("stream session open");
            recording
                .wait_ready(Duration::from_secs(10))
                .expect("record session open");

            let stream_consumer = stream
                .attach(
                    AttachOptions::new()
                        .with_queue_capacity(64)
                        .with_overflow(OverflowPolicy::DropOldest),
                )
                .expect("stream consumer");
            let record_consumer = recording
                .attach(
                    AttachOptions::new()
                        .with_queue_capacity(64)
                        .with_overflow(OverflowPolicy::DropOldest),
                )
                .expect("record consumer");

            let mut feeder = Feeder::new(&device, &stream).expect("D3D12 feeder");
            let mut ps = BTreeMap::new();
            let mut pr = BTreeMap::new();
            let deadline = Instant::now() + Duration::from_secs(20);
            let mut pts = 0u64;
            while pts < frames {
                assert!(Instant::now() < deadline, "timed out feeding two sessions");
                let Some(pending) = stream.begin() else {
                    thread::sleep(Duration::from_millis(2));
                    continue;
                };
                // One canvas copy, which queues the group's one conversion; the record session
                // joins that frame instead of converting it again.
                feeder
                    .clear(pending.slot, pending.value, pts)
                    .expect("clear canvas slot");
                stream.submitted(pending, pts);
                recording.feed(pending.value, pts);
                pts += 1;
                drain(&stream_consumer, &mut ps);
                drain(&record_consumer, &mut pr);
                thread::sleep(Duration::from_millis(2));
            }

            // The conversion of the last frame may still be in the converter's queue: wait for the
            // group to resolve every value it was handed before reading its counters.
            let settled = Instant::now() + Duration::from_secs(5);
            while ring.conversions() + ring.dropped() < frames && Instant::now() < settled {
                thread::sleep(Duration::from_millis(2));
            }
            let conversions = ring.conversions();
            let dropped = ring.dropped();
            let depth = ring.depth();
            assert_eq!(
                conversions + dropped,
                frames,
                "each frame is converted once for the whole group"
            );
            assert_eq!(dropped, 0, "no frame should be dropped at this pace");
            assert_eq!(
                depth,
                record.input_pool_size().max(live.input_pool_size()),
                "the ring is as deep as the deepest session's pool"
            );

            // Both sessions read every frame; each produces its own packet per frame, but the
            // reorder/look-ahead tails are still in NVENC at this point (a group's `shutdown`
            // closes the consumer queues before the worker flushes, so it cannot be used to collect
            // them). Assert on the packets both sessions did emit: they must cover a common run of
            // display positions.
            stream.shutdown();
            recording.shutdown();
            drain(&stream_consumer, &mut ps);
            drain(&record_consumer, &mut pr);
            let common: Vec<u64> = ps.keys().copied().filter(|p| pr.contains_key(p)).collect();
            assert!(
                common.len() >= frames as usize - record.input_pool_size(),
                "both sessions must encode the same frames: {} common of {} in {} stream / {} record",
                common.len(),
                frames,
                ps.len(),
                pr.len()
            );
            println!(
                "probe: 2 sessions (hashes {} / {}) on one group: {} conversions for {} frames, \
                 {} drops, ring depth {} (stream pool {}, record pool {}), {} / {} packet(s), {} \
                 common pts, {} ring allocation(s) over the run",
                stream.config_hash(),
                recording.config_hash(),
                conversions,
                frames,
                dropped,
                depth,
                live.input_pool_size(),
                record.input_pool_size(),
                ps.len(),
                pr.len(),
                common.len(),
                ring.slot_allocations()
            );
            // E9: the ring was created at the deepest pool the group needs, so a run of frames adds
            // no allocation at all (the counter is the bench's proof, not an inference).
            assert_eq!(
                ring.slot_allocations(),
                1,
                "the ring is allocated once, when it is created, and never grows in a steady run"
            );
        }
    }

    #[derive(Default)]
    struct StaticRecords {
        packets: u64,
        first_pts: Option<u64>,
        max_pts: Option<u64>,
        pts: std::collections::HashSet<u64>,
        next_dts: Option<i64>,
        bytes: u64,
        empty: u64,
        bad_dts: u64,
        bad_dts_order: u64,
    }

    /// A real static 1080p encode: one real frame, then repeats at the configured fps. Checks the
    /// acceptance for P1-2 on hardware: zero NV12 copies, zero skipped ticks, one packet per tick
    /// with correct first/last pts and no `dts > pts`. Run with
    /// `FERROUS_NVENC_STATIC_SECS=600 cargo test -p ferrous-nvenc hardware_static_scene -- --ignored --nocapture`.
    #[test]
    #[ignore = "needs an NVIDIA GPU and a D3D12 device"]
    fn hardware_static_scene_repeats_without_copies() {
        use std::sync::atomic::Ordering::Relaxed;

        let seconds: u64 = std::env::var("FERROUS_NVENC_STATIC_SECS")
            .ok()
            .and_then(|v| v.trim().parse().ok())
            .unwrap_or(3);
        let fps = 60u32;
        let config = Config {
            codec: Codec::H264,
            input: (1920, 1080),
            output: (1920, 1080),
            fps,
            rate: Rate::Cbr(6000),
            preset: 5,
            keyframe_interval_frames: fps * 2,
            lookahead: true,
            multipass: false,
            bframes: 3,
            b_ref: false,
        };
        let total = seconds.max(1) * u64::from(fps);

        let records = Arc::new(Mutex::new(StaticRecords::default()));
        let sink_records = Arc::clone(&records);
        let sink: Sink = Box::new(move |p| {
            let mut r = sink_records.lock();
            r.packets += 1;
            r.bytes += p.data.len() as u64;
            r.first_pts.get_or_insert(p.pts);
            r.max_pts = Some(r.max_pts.map_or(p.pts, |m| m.max(p.pts)));
            r.pts.insert(p.pts);
            if r.next_dts.is_some_and(|d| p.dts != d) {
                r.bad_dts_order += 1;
            }
            r.next_dts = Some(p.dts + 1);
            if p.data.is_empty() {
                r.empty += 1;
            }
            if p.dts > p.pts as i64 {
                r.bad_dts += 1;
            }
            true
        });

        // SAFETY: the D3D12 device is created below and outlives the encoder.
        unsafe {
            let mut device: Option<ID3D12Device> = None;
            D3D12CreateDevice(None, D3D_FEATURE_LEVEL_11_0, &mut device).expect("a D3D12 device");
            let device = device.expect("a D3D12 device");
            let mut encoder =
                GpuEncoder::new(&device, config.clone(), sink, false).expect("NVENC session");
            let mut feeder = Feeder::with(
                &device,
                encoder.slot_resources().to_vec(),
                encoder.ready_fence().clone(),
            )
            .expect("D3D12 feeder");

            // The one and only real picture. Everything after this is a repeat.
            let deadline = Instant::now() + Duration::from_secs(10);
            let pending = loop {
                if let Some(p) = encoder.begin() {
                    break p;
                }
                assert!(
                    Instant::now() < deadline,
                    "timed out waiting for a canvas slot"
                );
                thread::sleep(Duration::from_millis(1));
            };
            feeder
                .clear(pending.slot, pending.value, 0)
                .expect("clear canvas slot");
            encoder.submitted(pending, 0);

            // Pace the repeats like a real output so `skipped` measures the encoder, not the test.
            let start = Instant::now();
            for pts in 1..total {
                let due = start + Duration::from_secs_f64(pts as f64 / f64::from(fps));
                while Instant::now() < due {
                    thread::sleep(Duration::from_millis(1));
                }
                encoder.tick(pts);
            }

            // A moving scene afterwards: every tick must still get a canvas slot and a new picture,
            // using the ordinary `begin`/`submitted` path (the static path must not have poisoned
            // the input pool or the bitstream ring).
            let moving = 60u64;
            for m in 0..moving {
                let pts = total + m;
                let due = start + Duration::from_secs_f64(pts as f64 / f64::from(fps));
                while Instant::now() < due {
                    thread::sleep(Duration::from_millis(1));
                }
                let Some(p) = encoder.begin() else {
                    panic!("moving tick {pts} was skipped");
                };
                feeder
                    .clear(p.slot, p.value, pts)
                    .expect("clear canvas slot");
                encoder.submitted(p, pts);
            }
            let all_ticks = total + moving;

            // Closing the job channel makes the worker send EOS and collect every packet. The sink
            // is not behind a ConsumerHub here, so the flush still reaches it.
            encoder.stop_async();
            let deadline = Instant::now() + Duration::from_secs(60);
            while encoder.is_alive() && Instant::now() < deadline {
                thread::sleep(Duration::from_millis(5));
            }
            encoder.shutdown();

            let stats = &encoder.stats;
            let copies = stats.copies.load(Relaxed);
            let skipped = stats.skipped.load(Relaxed);
            let repeats = stats.repeats.load(Relaxed);
            let frames = stats.frames.load(Relaxed);
            let r = records.lock();
            println!(
                "static {seconds}s + {moving} moving / {}x{}: frames {frames}, repeats {repeats}, \
                 copies {copies}, skipped {skipped}, packets {}, unique pts {}, max pts {:?}, \
                 empty {}, bad dts {}, dts order errors {}, first pts {:?}, {} bytes",
                config.output.0,
                config.output.1,
                r.packets,
                r.pts.len(),
                r.max_pts,
                r.empty,
                r.bad_dts,
                r.bad_dts_order,
                r.first_pts,
                r.bytes
            );
            assert_eq!(copies, 0, "static repeats must not copy the NV12 frame");
            assert_eq!(skipped, 0, "static repeats must not skip ticks");
            assert_eq!(
                frames,
                1 + moving,
                "the static ticks only converted the first picture"
            );
            assert_eq!(repeats, total - 1);
            assert_eq!(r.bad_dts, 0, "dts never passes pts");
            assert_eq!(r.bad_dts_order, 0, "packets are in decode order");
            assert_eq!(
                r.packets, all_ticks,
                "one packet per tick, including the flush"
            );
            // B-frames are delivered in decode order, so the *last collected* pts is not the last
            // display position; the set of timestamps is the invariant.
            assert_eq!(r.pts.len(), all_ticks as usize);
            assert_eq!(r.max_pts, Some(all_ticks - 1));
            assert_eq!(r.first_pts, Some(0));
        }
    }

    /// Gap A on hardware: the H.264 bitstream the encoder produces signals the High profile. The
    /// session sets `profileGUID = NV_ENC_H264_PROFILE_HIGH_GUID` (NVENC's unset default varies by
    /// driver — measured High on this one), so the SPS must carry `profile_idc == 100` (High). Run with
    /// `cargo test -p ferrous-nvenc hardware_probe_h264_high_profile -- --ignored --nocapture`.
    #[test]
    #[ignore = "needs an NVIDIA GPU and a D3D12 device"]
    fn hardware_probe_h264_high_profile() {
        use crate::Sink;
        use crossbeam_channel::unbounded;

        install_logging();
        let config = Config {
            codec: Codec::H264,
            input: (640, 360),
            output: (640, 360),
            fps: 60,
            rate: Rate::Cbr(2000),
            preset: 5,
            keyframe_interval_frames: 120,
            lookahead: false,
            multipass: false,
            bframes: 0,
            b_ref: false,
        }
        .live_defaults();

        // SAFETY: a D3D12 device is created below and outlives the encoder and feeder.
        unsafe {
            let mut device: Option<ID3D12Device> = None;
            D3D12CreateDevice(None, D3D_FEATURE_LEVEL_11_0, &mut device).expect("a D3D12 device");
            let device = device.expect("a D3D12 device");
            let (tx, rx) = unbounded::<Vec<u8>>();
            let sink: Sink = Box::new(move |p| tx.send(p.data.to_vec()).is_ok());
            let mut encoder =
                GpuEncoder::new(&device, config.clone(), sink, false).expect("NVENC session");
            let mut feeder = Feeder::with(
                &device,
                encoder.slot_resources().to_vec(),
                encoder.ready_fence().clone(),
            )
            .expect("D3D12 feeder");

            // Feed enough frames that the first IDR (which carries the SPS) is collected.
            let deadline = Instant::now() + Duration::from_secs(20);
            let mut pts = 0u64;
            while pts < 8 {
                assert!(Instant::now() < deadline, "timed out feeding frames");
                let Some(pending) = encoder.begin() else {
                    thread::sleep(Duration::from_millis(1));
                    continue;
                };
                feeder
                    .clear(pending.slot, pending.value, pts)
                    .expect("clear canvas slot");
                encoder.submitted(pending, pts);
                pts += 1;
            }
            encoder.stop_async();
            let collect_until = Instant::now() + Duration::from_secs(10);
            let mut sps_profile: Option<u8> = None;
            while Instant::now() < collect_until {
                match rx.try_recv() {
                    Ok(packet) => {
                        if sps_profile.is_none() {
                            sps_profile = first_sps_profile_idc(&packet);
                        }
                    }
                    Err(_) if !encoder.is_alive() => break,
                    Err(_) => thread::sleep(Duration::from_millis(2)),
                }
            }
            if encoder.is_alive() {
                std::mem::forget(encoder);
            } else {
                encoder.shutdown();
            }
            let profile = sps_profile.expect("an H.264 packet carrying an SPS");
            println!("probe: H.264 SPS profile_idc = {profile} (High = 100, Main = 77)");
            assert_eq!(
                profile, 100,
                "the H.264 bitstream must signal the High profile (profile_idc 100)"
            );
        }
    }

    /// Finds the `profile_idc` of the first SPS NAL in an Annex B H.264 packet, or `None` when the
    /// packet carries no SPS. The SPS is NAL unit type 7; `profile_idc` is the first byte after the
    /// one-byte NAL header.
    fn first_sps_profile_idc(packet: &[u8]) -> Option<u8> {
        // Walk the start codes (00 00 01 or 00 00 00 01); each is followed by a NAL header byte.
        let mut i = 0usize;
        while i + 3 < packet.len() {
            let is_start = if packet[i] == 0 && packet[i + 1] == 0 && packet[i + 2] == 1 {
                Some(i + 3)
            } else if i + 4 < packet.len()
                && packet[i] == 0
                && packet[i + 1] == 0
                && packet[i + 2] == 0
                && packet[i + 3] == 1
            {
                Some(i + 4)
            } else {
                None
            };
            let Some(nal) = is_start else {
                i += 1;
                continue;
            };
            // NAL header byte: nal_ref_idc (2 bits) + nal_unit_type (5 bits). Type 7 is the SPS.
            if (packet[nal] & 0x1f) == 7 {
                return packet.get(nal + 1).copied();
            }
            i = nal;
        }
        None
    }

    /// Gap B on hardware: the AV1 bitstream the encoder produces is 10-bit when the driver confirms
    /// `NV_ENC_CAPS_SUPPORT_10BIT_ENCODE` — the session asks for `outputBitDepth = 10` from the 8-bit
    /// NV12 input, exactly FFmpeg's `-highbitdepth 1` (NVENC does the 8→10 conversion inside the
    /// encoder). Verified by decoding the collected bitstream with FFmpeg and reading the pixel
    /// format it reports — a trusted decoder, not a hand-rolled sequence-header parse. Needs
    /// `ffprobe` on PATH. Run with
    /// `cargo test -p ferrous-nvenc hardware_probe_av1_10bit_internal -- --ignored --nocapture`.
    #[test]
    #[ignore = "needs an NVIDIA GPU, a D3D12 device, and ffprobe on PATH"]
    fn hardware_probe_av1_10bit_internal() {
        use crate::Sink;
        use crossbeam_channel::unbounded;
        use std::process::Command;

        install_logging();
        let config = Config {
            codec: Codec::Av1,
            input: (640, 360),
            output: (640, 360),
            fps: 60,
            rate: Rate::Cbr(2000),
            preset: 5,
            keyframe_interval_frames: 120,
            lookahead: false,
            multipass: false,
            bframes: 0,
            b_ref: false,
        }
        .live_defaults();

        // SAFETY: a D3D12 device is created below and outlives the encoder and feeder.
        unsafe {
            let mut device: Option<ID3D12Device> = None;
            D3D12CreateDevice(None, D3D_FEATURE_LEVEL_11_0, &mut device).expect("a D3D12 device");
            let device = device.expect("a D3D12 device");
            let (tx, rx) = unbounded::<Vec<u8>>();
            let sink: Sink = Box::new(move |p| tx.send(p.data.to_vec()).is_ok());
            let mut encoder =
                GpuEncoder::new(&device, config.clone(), sink, false).expect("NVENC session");
            let mut feeder = Feeder::with(
                &device,
                encoder.slot_resources().to_vec(),
                encoder.ready_fence().clone(),
            )
            .expect("D3D12 feeder");

            let deadline = Instant::now() + Duration::from_secs(20);
            let mut pts = 0u64;
            while pts < 8 {
                assert!(Instant::now() < deadline, "timed out feeding frames");
                let Some(pending) = encoder.begin() else {
                    thread::sleep(Duration::from_millis(1));
                    continue;
                };
                feeder
                    .clear(pending.slot, pending.value, pts)
                    .expect("clear canvas slot");
                encoder.submitted(pending, pts);
                pts += 1;
            }
            encoder.stop_async();
            // Collect the whole bitstream (raw OBU) so FFmpeg can decode it.
            let collect_until = Instant::now() + Duration::from_secs(10);
            let mut bitstream: Vec<u8> = Vec::new();
            while Instant::now() < collect_until {
                match rx.try_recv() {
                    Ok(packet) => bitstream.extend_from_slice(&packet),
                    Err(_) if !encoder.is_alive() => break,
                    Err(_) => thread::sleep(Duration::from_millis(2)),
                }
            }
            if encoder.is_alive() {
                std::mem::forget(encoder);
            } else {
                encoder.shutdown();
            }
            assert!(
                !bitstream.is_empty(),
                "the encoder produced no AV1 packets to verify"
            );

            // Write the raw OBU bitstream and let FFmpeg report the pixel format it decodes.
            let path = std::env::temp_dir().join("ferrous_nvenc_av1_10bit_probe.obu");
            std::fs::write(&path, &bitstream).expect("write the probe bitstream");
            let output = Command::new("ffprobe")
                .args([
                    "-f",
                    "obu",
                    "-v",
                    "error",
                    "-select_streams",
                    "v:0",
                    "-show_entries",
                    "stream=pix_fmt",
                    "-of",
                    "default=noprint_wrappers=1",
                ])
                .arg(&path)
                .output()
                .expect("run ffprobe (is it on PATH?)");
            assert!(
                output.status.success(),
                "ffprobe failed: {}",
                String::from_utf8_lossy(&output.stderr)
            );
            let pix_fmt = String::from_utf8_lossy(&output.stdout);
            println!("probe: AV1 decoded pixel format = {}", pix_fmt.trim());
            assert!(
                pix_fmt.contains("10"),
                "the AV1 bitstream must decode as 10-bit (got {})",
                pix_fmt.trim()
            );
        }
    }
}
