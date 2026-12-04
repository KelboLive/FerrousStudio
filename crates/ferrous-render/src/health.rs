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
}

impl DeviceHealth {
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            id: NEXT_ID.fetch_add(1, Ordering::Relaxed),
            lost: AtomicBool::new(false),
            force_pending: AtomicBool::new(false),
            report: Mutex::new(None),
            taken: AtomicBool::new(false),
        })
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
            let text = error.to_string();
            if is_device_removal(&text) {
                log::error!("GPU device removed: {text}");
                on_error.record(LossKind::ErrorText, text);
            } else {
                log::error!("Handling wgpu errors as fatal by default");
                panic!("wgpu error: {text}\n");
            }
        }));
    }
    health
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
    }
}
