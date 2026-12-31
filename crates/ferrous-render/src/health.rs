//! Device-loss bookkeeping (M2 stage 1, see `docs/DEVICE-OWNERSHIP.md`).
//!
//! Detectors (the wgpu device-lost callback, an uncaptured error that names a removed device, the
//! stall counter, the debug hook) only **record** a loss here; they never tear anything down. The
//! render thread reads [`DeviceHealth::is_lost`] once per frame (one atomic load, no lock) and takes
//! the report once with [`DeviceHealth::take_new_report`]. Nothing in this module blocks, allocates
//! per frame, or touches the GPU.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

/// What noticed the loss.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LossKind {
    /// wgpu's device-lost callback fired.
    DeviceLost,
    /// An uncaptured error whose text names a removed/reset/hung device.
    ErrorText,
    /// GPU waits gave up N times in a row on a device the driver reports as removed.
    Stalls,
}

/// The first loss seen on a device.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LossReport {
    pub kind: LossKind,
    /// wgpu's reason and message, or the error text.
    pub detail: String,
    /// True when the debug hook asked for it (`FERROUS_FORCE_DEVICE_LOSS`): a test, not a fault.
    pub forced: bool,
}

static NEXT_ID: AtomicU64 = AtomicU64::new(1);

/// One per wgpu device. Cheap to clone through its `Arc`.
pub struct DeviceHealth {
    id: u64,
    lost: AtomicBool,
    force_pending: AtomicBool,
    report: Mutex<Option<LossReport>>,
    taken: AtomicBool,
    /// Errors that arrived after the loss was recorded and were logged instead of acted on.
    suppressed: AtomicU64,
}

impl DeviceHealth {
    /// Creates a shared device-health tracker.
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            id: NEXT_ID.fetch_add(1, Ordering::Relaxed),
            lost: AtomicBool::new(false),
            force_pending: AtomicBool::new(false),
            report: Mutex::new(None),
            taken: AtomicBool::new(false),
            suppressed: AtomicU64::new(0),
        })
    }

    /// Counts an error that arrived after the loss; returns how many there have been including this one.
    pub fn note_suppressed(&self) -> u64 {
        self.suppressed.fetch_add(1, Ordering::Relaxed) + 1
    }

    /// Errors seen (and ignored) after the loss was recorded.
    pub fn suppressed(&self) -> u64 {
        self.suppressed.load(Ordering::Relaxed)
    }

    /// A process-unique id, so a callback from a retired device is never mistaken for the new one's.
    pub fn id(&self) -> u64 {
        self.id
    }

    /// Whether a loss has been recorded. One atomic load; safe to call every frame.
    pub fn is_lost(&self) -> bool {
        self.lost.load(Ordering::Acquire)
    }

    /// Marks the next recorded loss as one the debug hook caused.
    pub fn expect_forced(&self) {
        self.force_pending.store(true, Ordering::Release);
    }

    /// Records a loss. The first one wins and later ones are ignored. Returns whether this was the first.
    pub fn record(&self, kind: LossKind, detail: impl Into<String>) -> bool {
        let mut slot = self.report.lock().unwrap_or_else(|e| e.into_inner());
        if slot.is_some() {
            return false;
        }
        *slot = Some(LossReport {
            kind,
            detail: detail.into(),
            forced: self.force_pending.load(Ordering::Acquire),
        });
        drop(slot);
        self.lost.store(true, Ordering::Release);
        true
    }

    /// The recorded loss, if any.
    pub fn report(&self) -> Option<LossReport> {
        self.report
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// The recorded loss the first time it is asked for, then `None`: the caller raises one event.
    pub fn take_new_report(&self) -> Option<LossReport> {
        if !self.is_lost() || self.taken.swap(true, Ordering::AcqRel) {
            return None;
        }
        self.report()
    }
}

/// Whether an error message says the GPU device was removed, reset or hung (DXGI/D3D12 wording as
/// wgpu forwards it, and wgpu's own "device is lost").
pub fn is_device_removal(text: &str) -> bool {
    let t = text.to_ascii_lowercase();
    [
        "device_removed",
        "device removed",
        "device_hung",
        "device hung",
        "device_reset",
        "device reset",
        "device is lost",
        "device lost",
        "parent device is lost",
        "gpu removed",
    ]
    .iter()
    .any(|needle| t.contains(needle))
}

/// `FERROUS_FORCE_DEVICE_LOSS=N` or `N,M`: destroy the compositor's device on frame `first`, and again
/// every `every` frames after it (after a rebuild). Frame numbers start at 1. Anything else is `None`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ForceLoss {
    pub first: u64,
    pub every: Option<u64>,
}

impl ForceLoss {
    /// Parses a `first[,every]` forced-loss schedule.
    pub fn parse(text: &str) -> Option<Self> {
        let mut parts = text.trim().split(',');
        let first: u64 = parts.next()?.trim().parse().ok().filter(|n| *n >= 1)?;
        let every = match parts.next() {
            None => None,
            Some(p) => Some(p.trim().parse::<u64>().ok().filter(|n| *n >= 1)?),
        };
        if parts.next().is_some() {
            return None;
        }
        Some(Self { first, every })
    }

    /// Whether frame `frame` (counting from 1) is one to destroy the device on.
    pub fn fires_on(&self, frame: u64) -> bool {
        match self.every {
            _ if frame == self.first => true,
            Some(m) => frame > self.first && (frame - self.first).is_multiple_of(m),
            None => false,
        }
    }

    /// The setting from the environment. Debug builds only: a release build never reads it.
    pub fn from_env() -> Option<Self> {
        if cfg!(debug_assertions) {
            Self::parse(&std::env::var("FERROUS_FORCE_DEVICE_LOSS").ok()?)
        } else {
            None
        }
    }
}

/// Hooks `device`'s lost callback (and, for a device the compositor owns, its uncaptured-error
/// handler) to a new [`DeviceHealth`].
///
/// `lent` is true for the egui window's device: its uncaptured-error handler belongs to the app
/// (which filters the resize race and panics on the rest) and wgpu keeps one per device, so ours is
/// not installed there; only the lost callback is. On an owned device the handler keeps wgpu's default
/// for every error that is not a device removal (log, then panic) and records the removal instead of
/// panicking, which is the point of stage 1.
pub(crate) fn install(device: &wgpu::Device, lent: bool) -> Arc<DeviceHealth> {
    let health = DeviceHealth::new();
    let on_lost = health.clone();
    device.set_device_lost_callback(move |reason, message| {
        on_lost.record(LossKind::DeviceLost, format!("{reason:?}: {message}"));
    });
    if !lent {
        let on_error = health.clone();
        device.on_uncaptured_error(Arc::new(move |error: wgpu::Error| {
            handle_uncaptured(&on_error, &error.to_string());
        }));
    }
    health
}

/// What the uncaptured-error handler decided for one error.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ErrorAction {
    /// The text names a removed device and no loss was recorded yet: it is now.
    Recorded,
    /// A loss was already recorded, so this error is its consequence (a buffer or texture the dead
    /// device destroyed, a submit it refused): counted and logged, nothing else.
    Suppressed,
    /// No loss is recorded and the text is not a removal: a real bug, fatal as wgpu's default.
    Fatal,
}

/// The decision, without the side effects of logging or panicking, so it can be tested.
///
/// The loss check comes first and is the only thing that turns "destroyed" errors into noise: the same
/// text with no loss recorded is still [`ErrorAction::Fatal`], so a use-after-destroy bug on a healthy
/// device is not hidden.
pub fn classify_uncaptured(health: &DeviceHealth, text: &str) -> ErrorAction {
    if health.is_lost() {
        health.note_suppressed();
        ErrorAction::Suppressed
    } else if is_device_removal(text) {
        // `record` can lose a race with the lost callback on another thread; either way it is a loss.
        health.record(LossKind::ErrorText, text);
        ErrorAction::Recorded
    } else {
        ErrorAction::Fatal
    }
}

/// The handler body: never panics once a loss is recorded.
pub(crate) fn handle_uncaptured(health: &DeviceHealth, text: &str) {
    match classify_uncaptured(health, text) {
        ErrorAction::Recorded => log::error!("GPU device removed: {text}"),
        ErrorAction::Suppressed => {
            let n = health.suppressed();
            // The first few, then rarely: a dead device can produce an error per call.
            if n <= 3 || n.is_power_of_two() {
                log::warn!("GPU error after the device was lost (#{n}, ignored): {text}");
            }
        }
        ErrorAction::Fatal => {
            log::error!("Handling wgpu errors as fatal by default");
            panic!("wgpu error: {text}\n");
        }
    }
}

/// What the render loop asks of a device, so the guard below can be tested with a fake.
///
/// Stage 1 of M2 only needs the debug hook's destroy.
pub trait DeviceOps {
    /// Destroys the device on purpose and records the loss before returning.
    fn force_loss(&self);
}

/// The render loop's per-frame view of device health: holds the loop once a loss is recorded, fires
/// the debug hook, and hands out the one loss report.
///
/// Once [`LossGuard::is_held`] is true the loop must do no GPU work at all (no record, submit, map,
/// unmap, poll or wait). That is the whole contract; stage 2 replaces "held" with "rebuilding".
pub struct LossGuard {
    /// Every compositor device the loop depends on (the program canvas and, when configured, the
    /// vertical one). A loss on any of them holds the loop and, from stage 2, rebuilds all of them.
    health: Vec<Arc<DeviceHealth>>,
    force: Option<ForceLoss>,
    frames: u64,
}

impl LossGuard {
    /// Creates a guard watching `health` and a forced-loss schedule.
    pub fn new(health: Option<Arc<DeviceHealth>>, force: Option<ForceLoss>) -> Self {
        Self {
            health: health.into_iter().collect(),
            force,
            frames: 0,
        }
    }

    /// Watches these devices from now on, in place of the previous set (after a rebuild). The frame
    /// count is kept, so `FERROUS_FORCE_DEVICE_LOSS=N,M` keeps its rhythm across rebuilds.
    pub fn set_health(&mut self, health: impl IntoIterator<Item = Arc<DeviceHealth>>) {
        self.health = health.into_iter().collect();
    }

    /// True once a loss is recorded on any watched device. One atomic load each; check it before any
    /// GPU work in the frame.
    pub fn is_held(&self) -> bool {
        self.health.iter().any(|h| h.is_lost())
    }

    /// Call once at the end of a frame that did GPU work. Counts it; when the debug hook says this is
    /// the frame, destroys the device through `ops` (which records the loss before returning); then
    /// returns the loss report the first time there is one. The caller publishes it before anything
    /// else, then skips the rest of the frame.
    pub fn end_frame(&mut self, ops: &impl DeviceOps) -> Option<LossReport> {
        self.frames += 1;
        if !self.is_held() && self.force.is_some_and(|f| f.fires_on(self.frames)) {
            log::warn!(
                "FERROUS_FORCE_DEVICE_LOSS: destroying the GPU device on frame {}",
                self.frames
            );
            ops.force_loss();
        }
        self.take_report()
    }

    /// The loss report, the first time there is one. A loss that arrived between frames (a callback on
    /// another thread) is reported from the held iteration through this.
    pub fn take_report(&self) -> Option<LossReport> {
        self.health.iter().find_map(|h| h.take_new_report())
    }
}

/// What a rebuild after a loss builds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RebuildPlan {
    /// A new GPU compositor.
    Gpu,
    /// The CPU compositor: the device keeps getting lost, so stop trusting it for this session.
    Cpu,
}

/// Decides, per loss, whether to rebuild on the GPU again or give up on it.
///
/// More than `max` losses inside `window` means the device (or its driver) is not coming back, so the
/// loop falls back to the CPU compositor and stays there. A failed GPU creation falls back by itself
/// (`Renderer::new` returns the CPU backend), so that case needs no entry here.
#[derive(Clone, Debug)]
pub struct RebuildPolicy {
    window: std::time::Duration,
    max: usize,
    losses: std::collections::VecDeque<std::time::Instant>,
    cpu: bool,
}

impl RebuildPolicy {
    /// More than 3 losses within 30 s.
    pub const DEFAULT_WINDOW: std::time::Duration = std::time::Duration::from_secs(30);
    /// Default maximum losses tolerated inside the window.
    pub const DEFAULT_MAX: usize = 3;

    /// Creates a policy with the given window and maximum.
    pub fn new(window: std::time::Duration, max: usize) -> Self {
        Self {
            window,
            max,
            losses: Default::default(),
            cpu: false,
        }
    }

    /// The defaults; debug builds also read `FERROUS_REBUILD_STORM=<seconds>,<max>` so a forced-loss
    /// run of many cycles does not trip the fallback. A release build never reads it.
    pub fn from_env() -> Self {
        let custom = if cfg!(debug_assertions) {
            std::env::var("FERROUS_REBUILD_STORM")
                .ok()
                .and_then(|v| Self::parse(&v))
        } else {
            None
        };
        custom.unwrap_or_else(|| Self::new(Self::DEFAULT_WINDOW, Self::DEFAULT_MAX))
    }

    /// Parses a `seconds,max` rebuild policy.
    pub fn parse(text: &str) -> Option<Self> {
        let (secs, max) = text.split_once(',')?;
        let secs: u64 = secs.trim().parse().ok()?;
        let max: usize = max.trim().parse().ok()?;
        Some(Self::new(std::time::Duration::from_secs(secs), max))
    }

    /// Records a loss at `now` and says what to build.
    pub fn on_loss(&mut self, now: std::time::Instant) -> RebuildPlan {
        if self.cpu {
            return RebuildPlan::Cpu;
        }
        self.losses.push_back(now);
        while self
            .losses
            .front()
            .is_some_and(|t| now.saturating_duration_since(*t) > self.window)
        {
            self.losses.pop_front();
        }
        if self.losses.len() > self.max {
            self.cpu = true;
            RebuildPlan::Cpu
        } else {
            RebuildPlan::Gpu
        }
    }

    /// True once the policy has given up on the GPU.
    pub fn is_cpu(&self) -> bool {
        self.cpu
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_first_loss_wins_and_is_reported_once() {
        let h = DeviceHealth::new();
        assert!(!h.is_lost());
        assert_eq!(h.take_new_report(), None);
        assert!(h.record(LossKind::ErrorText, "DXGI_ERROR_DEVICE_REMOVED"));
        assert!(!h.record(LossKind::DeviceLost, "Unknown: later"));
        assert!(h.is_lost());
        let r = h.take_new_report().expect("a report");
        assert_eq!(r.kind, LossKind::ErrorText);
        assert_eq!(r.detail, "DXGI_ERROR_DEVICE_REMOVED");
        assert!(!r.forced);
        assert_eq!(h.take_new_report(), None, "raised once");
        assert_eq!(
            h.report().map(|r| r.kind),
            Some(LossKind::ErrorText),
            "still readable"
        );
    }

    #[test]
    fn a_forced_loss_is_marked() {
        let h = DeviceHealth::new();
        h.expect_forced();
        h.record(LossKind::DeviceLost, "Destroyed: test");
        assert!(h.report().unwrap().forced);
    }

    #[test]
    fn ids_are_unique() {
        assert_ne!(DeviceHealth::new().id(), DeviceHealth::new().id());
    }

    #[test]
    fn removal_text_is_recognised() {
        for yes in [
            "DXGI_ERROR_DEVICE_REMOVED",
            "Parent device is lost",
            "the GPU device was removed: device removed by driver",
            "DXGI_ERROR_DEVICE_HUNG (0x887A0006)",
            "device reset",
        ] {
            assert!(is_device_removal(yes), "{yes}");
        }
        for no in [
            "Validation Error: buffer too small",
            "Out of memory",
            "WindowResize: the GPU must come idle",
            "",
        ] {
            assert!(!is_device_removal(no), "{no}");
        }
    }

    #[test]
    fn the_force_setting_parses_strictly() {
        assert_eq!(
            ForceLoss::parse("120"),
            Some(ForceLoss {
                first: 120,
                every: None
            })
        );
        assert_eq!(
            ForceLoss::parse(" 5 , 30 "),
            Some(ForceLoss {
                first: 5,
                every: Some(30)
            })
        );
        for bad in ["", "0", "-1", "x", "5,", "5,0", "5,x", "5,6,7", "1.5"] {
            assert_eq!(ForceLoss::parse(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn the_force_frames_are_exact() {
        let once = ForceLoss::parse("3").unwrap();
        assert_eq!(
            (1..=10).filter(|f| once.fires_on(*f)).collect::<Vec<_>>(),
            [3]
        );
        let rep = ForceLoss::parse("3,4").unwrap();
        assert_eq!(
            (1..=16).filter(|f| rep.fires_on(*f)).collect::<Vec<_>>(),
            [3, 7, 11, 15]
        );
    }

    /// A real device: destroying it must reach the health record through the lost callback. Skipped
    /// where the machine has no adapter (headless CI).
    #[test]
    fn destroying_a_real_device_is_recorded() {
        let _creating = crate::gpu::device_creation_lock();
        let instance =
            wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env());
        let Ok(adapter) = pollster::block_on(instance.request_adapter(&Default::default())) else {
            eprintln!("no adapter; skipped");
            return;
        };
        let Ok((device, _queue)) = pollster::block_on(adapter.request_device(&Default::default()))
        else {
            eprintln!("no device; skipped");
            return;
        };
        let health = install(&device, false);
        health.expect_forced();
        device.destroy();
        let _ = device.poll(wgpu::PollType::Poll);
        assert!(
            health.is_lost(),
            "the lost callback did not fire after destroy()"
        );
        let r = health.take_new_report().unwrap();
        assert_eq!(r.kind, LossKind::DeviceLost);
        assert!(r.detail.starts_with("Destroyed"), "{}", r.detail);
        assert!(r.forced);
        // What the engine hit: the next call on the destroyed device. It must not panic.
        let b = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("preview"),
            size: 64,
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        b.unmap();
        let _ = device.poll(wgpu::PollType::Poll);
    }

    const DESTROYED: &str =
        "Validation Error\nCaused by:\n  In Buffer::buffer_unmap\n    Buffer with 'preview' label has been destroyed";

    #[test]
    fn a_destroyed_resource_error_after_a_recorded_loss_does_not_panic() {
        let h = DeviceHealth::new();
        assert!(h.record(LossKind::DeviceLost, "Destroyed: test"));
        assert_eq!(classify_uncaptured(&h, DESTROYED), ErrorAction::Suppressed);
        for _ in 0..10 {
            handle_uncaptured(&h, DESTROYED); // would panic if it reached the fatal branch
        }
        assert_eq!(h.suppressed(), 11);
        // the recorded loss is untouched
        assert_eq!(h.report().unwrap().kind, LossKind::DeviceLost);
    }

    #[test]
    fn the_same_error_without_a_loss_is_still_fatal() {
        let h = DeviceHealth::new();
        assert_eq!(classify_uncaptured(&h, DESTROYED), ErrorAction::Fatal);
        assert!(!h.is_lost());
        assert_eq!(h.suppressed(), 0);
    }

    #[test]
    #[should_panic(expected = "wgpu error")]
    fn the_handler_still_panics_on_a_healthy_device() {
        handle_uncaptured(&DeviceHealth::new(), DESTROYED);
    }

    #[test]
    fn a_removal_error_is_recorded_once_and_later_errors_are_suppressed() {
        let h = DeviceHealth::new();
        assert_eq!(
            classify_uncaptured(&h, "DXGI_ERROR_DEVICE_REMOVED"),
            ErrorAction::Recorded
        );
        assert_eq!(
            classify_uncaptured(&h, "DXGI_ERROR_DEVICE_REMOVED"),
            ErrorAction::Suppressed
        );
        assert_eq!(h.report().unwrap().kind, LossKind::ErrorText);
    }

    /// A fake device that counts every call the "loop" makes on it.
    struct Fake {
        health: Arc<DeviceHealth>,
        calls: std::cell::Cell<u32>,
        destroys: std::cell::Cell<u32>,
    }

    impl Fake {
        /// One frame of GPU work.
        fn work(&self) {
            self.calls.set(self.calls.get() + 1);
        }
    }

    impl DeviceOps for Fake {
        fn force_loss(&self) {
            self.destroys.set(self.destroys.get() + 1);
            self.health.expect_forced();
            self.health
                .record(LossKind::DeviceLost, "Destroyed: forced");
        }
    }

    /// The loop shape the engine uses: gate at the top, work, then `end_frame`; on a report, publish
    /// and skip the rest of the frame.
    fn run(frames: u32, guard: &mut LossGuard, fake: &Fake) -> Vec<LossReport> {
        let mut reports = Vec::new();
        for _ in 0..frames {
            if guard.is_held() {
                reports.extend(guard.take_report());
                continue;
            }
            fake.work();
            if let Some(r) = guard.end_frame(fake) {
                reports.push(r);
                continue;
            }
        }
        reports
    }

    #[test]
    fn after_a_loss_the_loop_makes_no_device_calls() {
        let health = DeviceHealth::new();
        let fake = Fake {
            health: health.clone(),
            calls: Default::default(),
            destroys: Default::default(),
        };
        let mut guard = LossGuard::new(Some(health), ForceLoss::parse("60"));
        let reports = run(1000, &mut guard, &fake);
        assert_eq!(fake.calls.get(), 60, "work on frames 1..=60 only");
        assert_eq!(fake.destroys.get(), 1);
        assert_eq!(reports.len(), 1, "exactly one report");
        assert!(reports[0].forced);
        assert!(!reports[0].detail.is_empty());
        assert!(guard.is_held());
    }

    #[test]
    fn a_loss_from_a_callback_holds_the_loop_on_the_next_frame() {
        let health = DeviceHealth::new();
        let fake = Fake {
            health: health.clone(),
            calls: Default::default(),
            destroys: Default::default(),
        };
        let mut guard = LossGuard::new(Some(health.clone()), None);
        let mut reports = run(10, &mut guard, &fake);
        health.record(LossKind::DeviceLost, "Unknown: driver reset"); // another thread, between frames
        reports.extend(run(10, &mut guard, &fake));
        assert_eq!(fake.calls.get(), 10, "no work after the loss");
        assert_eq!(fake.destroys.get(), 0);
        assert_eq!(reports.len(), 1, "reported from the held iteration, once");
        assert!(!reports[0].forced);
    }

    #[test]
    fn a_cpu_renderer_has_nothing_to_lose() {
        let mut guard = LossGuard::new(None, ForceLoss::parse("1"));
        assert!(!guard.is_held());
        struct Never;
        impl DeviceOps for Never {
            fn force_loss(&self) {}
        }
        assert!(guard.end_frame(&Never).is_none());
        assert!(!guard.is_held());
    }

    #[test]
    fn a_loss_on_any_watched_device_holds_the_loop() {
        let (a, b) = (DeviceHealth::new(), DeviceHealth::new());
        let mut guard = LossGuard::new(Some(a.clone()), None);
        guard.set_health([a.clone(), b.clone()]);
        assert!(!guard.is_held());
        b.record(LossKind::DeviceLost, "Unknown: the vertical device");
        assert!(guard.is_held());
        let r = guard.take_report().expect("report");
        assert_eq!(r.detail, "Unknown: the vertical device");
        assert!(guard.take_report().is_none(), "once");
        // A rebuild installs fresh devices and releases the hold.
        guard.set_health([DeviceHealth::new(), DeviceHealth::new()]);
        assert!(!guard.is_held());
    }

    #[test]
    fn ten_forced_cycles_bump_once_each_and_make_no_calls_on_dead_devices() {
        // The engine's loop shape, with a rebuild in the held iteration.
        struct Dev {
            health: Arc<DeviceHealth>,
            calls: std::cell::Cell<u32>,
        }
        struct Ops<'a>(&'a Dev);
        impl DeviceOps for Ops<'_> {
            fn force_loss(&self) {
                self.0.health.expect_forced();
                self.0
                    .health
                    .record(LossKind::DeviceLost, "Destroyed: forced");
            }
        }
        let mut dev = Dev {
            health: DeviceHealth::new(),
            calls: Default::default(),
        };
        let mut guard = LossGuard::new(Some(dev.health.clone()), ForceLoss::parse("5,12"));
        let mut policy = RebuildPolicy::new(std::time::Duration::from_secs(30), 3);
        let t0 = std::time::Instant::now();
        let (mut epoch, mut dead_calls, mut rebuilds) = (1u64, 0u32, 0u32);
        let mut dead_ids = vec![];
        for tick in 0..1000u32 {
            if guard.is_held() {
                let _ = guard.take_report();
                // spaced like a real run: far enough apart not to look like a storm
                let plan =
                    policy.on_loss(t0 + std::time::Duration::from_secs(40 * rebuilds as u64));
                assert_eq!(plan, RebuildPlan::Gpu);
                dead_ids.push(dev.health.id());
                dev = Dev {
                    health: DeviceHealth::new(),
                    calls: Default::default(),
                };
                guard.set_health([dev.health.clone()]);
                epoch += 1;
                rebuilds += 1;
                continue;
            }
            if dead_ids.contains(&dev.health.id()) {
                dead_calls += 1;
            }
            dev.calls.set(dev.calls.get() + 1);
            let _ = guard.end_frame(&Ops(&dev));
            let _ = tick;
            if rebuilds == 10 {
                break;
            }
        }
        assert_eq!(rebuilds, 10);
        assert_eq!(epoch, 11, "one bump per cycle");
        assert_eq!(dead_calls, 0);
        dead_ids.sort_unstable();
        dead_ids.dedup();
        assert_eq!(dead_ids.len(), 10, "ten different devices were retired");
    }

    #[test]
    fn four_losses_inside_the_window_fall_back_to_the_cpu() {
        let t0 = std::time::Instant::now();
        let s = std::time::Duration::from_secs;
        let mut p = RebuildPolicy::new(s(30), 3);
        assert_eq!(p.on_loss(t0), RebuildPlan::Gpu);
        assert_eq!(p.on_loss(t0 + s(5)), RebuildPlan::Gpu);
        assert_eq!(p.on_loss(t0 + s(10)), RebuildPlan::Gpu);
        assert!(!p.is_cpu());
        assert_eq!(
            p.on_loss(t0 + s(15)),
            RebuildPlan::Cpu,
            "the fourth within 30 s"
        );
        assert!(p.is_cpu());
        assert_eq!(
            p.on_loss(t0 + s(500)),
            RebuildPlan::Cpu,
            "and it stays there"
        );
    }

    #[test]
    fn losses_outside_the_window_do_not_add_up() {
        let t0 = std::time::Instant::now();
        let s = std::time::Duration::from_secs;
        let mut p = RebuildPolicy::new(s(30), 3);
        for i in 0..20 {
            assert_eq!(p.on_loss(t0 + s(31 * i)), RebuildPlan::Gpu, "loss {i}");
        }
        // three in quick succession are still fine; the fourth is not
        let mut q = RebuildPolicy::new(s(30), 3);
        for i in 0..3 {
            assert_eq!(q.on_loss(t0 + s(i)), RebuildPlan::Gpu);
        }
        assert_eq!(q.on_loss(t0 + s(29)), RebuildPlan::Cpu);
    }

    #[test]
    fn the_storm_setting_parses_strictly() {
        let p = RebuildPolicy::parse(" 2 , 9 ").unwrap();
        assert_eq!(p.max, 9);
        assert_eq!(p.window, std::time::Duration::from_secs(2));
        for bad in ["", "5", "5,", ",5", "a,b", "5,6,7", "-1,2"] {
            assert!(RebuildPolicy::parse(bad).is_none(), "{bad:?}");
        }
    }
}
