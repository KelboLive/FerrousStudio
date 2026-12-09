//! The CPU/GPU path-demand mechanism shared by every capture source.
//!
//! A source publishes up to two pictures per sample: a shared GPU one (the compositor samples it,
//! or uploads the CPU planes itself) and CPU pixels (a filter, a plugin, a Link sender, the CPU
//! compositor). "Which paths does this sample take?" is always answered from two facts: is the GPU
//! path available, and did a consumer *ask* for either path recently. That mechanism — one epoch,
//! one stamp, one grace, one predicate — lives here.
//!
//! The **policies** stay in the sources, and they differ on purpose:
//!
//! - `mfmedia` (files): CPU when asked, or when the source has no GPU path at all
//!   (`decide(gpu_available, gpu_wanted, cpu_wanted, true)` with `gpu_ok = gpu_available`). A
//!   capable source with no consumer publishes **nothing**: the NV12→BGRA conversion and its
//!   4-slot ring are not paid for nobody (AUDIT #35). This is why `fallback` is gated by
//!   `!gpu_ok` in [`decide`]: "capable but nobody asked" must not force CPU pixels.
//! - `dxgi` (desktop): CPU when asked, or **always** when the GPU path is off
//!   (`decide(gpu_on, true, cpu_wanted, true)`). Its shared/held GPU path is opt-in, so a source
//!   the compositor does not draw from the GPU must still hand out CPU pixels.
//! - `wgc` (display/window/game): CPU when asked, or when the GPU path is off **and** the source
//!   is not an unpolled idle candidate (`decide(gpu_on, true, cpu_wanted, !idle_cpu)`). A window
//!   kept alive by `keep_running` but not composed must not copy pixels every frame.
//! - `mfcam` (cameras): CPU when asked, or for the per-frame fallbacks (this sample has no GPU
//!   picture, all shared slots are held by the consumer, not yet primed). A camera has no GPU
//!   demand stamp — it converts on the GPU whenever it is capable — so it passes
//!   `gpu_wanted = true` and lets the fallback terms carry the policy.
//!
//! Do not fold these into one policy. In particular, `fallback && !gpu_ok` (rather than an
//! unconditional CPU fallback) is what keeps "capable, nobody asked ⇒ publish nothing" (mfmedia)
//! distinct from "GPU path off ⇒ always CPU" (dxgi).
//!
//! `dxgi`'s GPU *lease* (`gpu_polled_at` / `warm`) is deliberately not a [`Demand`]: it has an
//! inclusive edge (a poll exactly on the lease still counts), a 500 ms lease, and it asks "may I
//! hold this surface for a consumer" rather than "does anyone want pixels". Folding it in would
//! change when the held path is allowed.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// How long a consumer's request keeps a path on. A consumer polled once a second stays warm; one
/// that stops keeps the path on for one more grace, so a path never toggles per frame.
pub(crate) const DEMAND_GRACE: Duration = Duration::from_secs(2);

/// "Someone asked for this path just now", stamped on a shared epoch.
///
/// Cloning shares the stamp (the source handle and its capture thread each hold a clone); the
/// epoch is copied, so both measure from the same origin. `0` means "never asked".
#[derive(Clone, Debug)]
pub(crate) struct Demand {
    epoch: Instant,
    stamp: Arc<AtomicU64>,
}

impl Demand {
    pub(crate) fn new() -> Self {
        Self {
            epoch: Instant::now(),
            stamp: Arc::new(AtomicU64::new(0)),
        }
    }

    /// Records that a consumer asked just now. A request in the first millisecond of the epoch is
    /// stamped `1`, never `0` ("never"), so a poll at t≈0 still counts.
    pub(crate) fn note(&self) {
        self.stamp.store(
            (self.epoch.elapsed().as_millis() as u64).max(1),
            Ordering::Relaxed,
        );
    }

    /// [`note`](Self::note) only when `asked`. The media source's "engine polled before the first
    /// shared frame is the engine looking too early, not a request for CPU pixels" guard is this.
    pub(crate) fn note_if(&self, asked: bool) {
        if asked {
            self.note();
        }
    }

    /// Whether a consumer asked within [`DEMAND_GRACE`].
    pub(crate) fn recent(&self) -> bool {
        let now_ms = self.epoch.elapsed().as_millis() as u64;
        within(self.stamp.load(Ordering::Relaxed), now_ms)
    }
}

/// The pure core of [`Demand::recent`]: a stamp of `0` is "never asked", which is never recent.
fn within(last: u64, now_ms: u64) -> bool {
    last != 0 && now_ms.saturating_sub(last) < DEMAND_GRACE.as_millis() as u64
}

/// Which publication paths a frame takes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Paths {
    /// Publish a shared GPU frame.
    pub gpu: bool,
    /// Publish CPU pixels.
    pub cpu: bool,
}

/// Why a path is on (or off), so a log line or a test can name the case.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Reason {
    /// A consumer asked within [`DEMAND_GRACE`].
    Asked,
    /// No consumer asked within the grace.
    NotAsked,
    /// The source has no GPU path: the CPU path is its fallback.
    NoGpuPath,
}

/// [`decide`] keeping the reason for each path.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Decision {
    pub paths: Paths,
    pub gpu: Reason,
    pub cpu: Reason,
}

/// `gpu` when the source is capable and asked for it; `cpu` when asked, or when the source has no
/// GPU path at all (`fallback && !gpu_ok`).
pub(crate) fn decide(gpu_ok: bool, gpu_wanted: bool, cpu_wanted: bool, fallback: bool) -> Paths {
    explain(gpu_ok, gpu_wanted, cpu_wanted, fallback).paths
}

/// [`decide`] with the reasons kept. Nothing logs it yet; the decision-table tests use it, and a
/// future stats line can say which case a source is in.
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn explain(
    gpu_ok: bool,
    gpu_wanted: bool,
    cpu_wanted: bool,
    fallback: bool,
) -> Decision {
    let gpu = gpu_ok && gpu_wanted;
    let cpu = cpu_wanted || (fallback && !gpu_ok);
    Decision {
        paths: Paths { gpu, cpu },
        gpu: match (gpu, gpu_ok) {
            (true, _) => Reason::Asked,
            (false, true) => Reason::NotAsked,
            (false, false) => Reason::NoGpuPath,
        },
        cpu: if cpu_wanted {
            Reason::Asked
        } else if cpu {
            Reason::NoGpuPath
        } else {
            Reason::NotAsked
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_demand_lapses_after_the_grace_and_not_before() {
        assert!(!within(0, 0), "never asked");
        assert!(within(1, 0), "a stamp made in the first millisecond counts");
        assert!(
            within(1_000, 1_000 + 1_999),
            "the frame before the grace ended"
        );
        assert!(!within(1_000, 1_000 + 2_000), "the grace has run out");
        assert_eq!(DEMAND_GRACE, Duration::from_secs(2));
    }

    #[test]
    fn noting_stamps_now_and_only_when_asked() {
        let demand = Demand::new();
        assert!(!demand.recent(), "nothing asked yet");
        demand.note_if(false);
        assert!(!demand.recent(), "the guard refused the request");
        demand.note_if(true);
        assert!(demand.recent(), "the request that just happened counts");
        let clone = demand.clone();
        assert!(clone.recent(), "a clone shares the stamp");
        clone.note();
        assert!(demand.recent(), "a clone stamps the shared epoch");
    }

    #[test]
    fn the_decision_rule_is_capability_plus_demand() {
        // Capable, nobody asked: nothing is published (the #35 rule).
        assert_eq!(
            decide(true, false, false, true),
            Paths {
                gpu: false,
                cpu: false
            }
        );
        assert_eq!(
            decide(true, true, false, true),
            Paths {
                gpu: true,
                cpu: false
            }
        );
        assert_eq!(
            decide(true, false, true, true),
            Paths {
                gpu: false,
                cpu: true
            }
        );
        assert_eq!(
            decide(true, true, true, true),
            Paths {
                gpu: true,
                cpu: true
            }
        );
        // No GPU path: the fallback decides whether CPU pixels are made.
        assert_eq!(
            decide(false, true, false, true),
            Paths {
                gpu: false,
                cpu: true
            }
        );
        assert_eq!(
            decide(false, true, false, false),
            Paths {
                gpu: false,
                cpu: false
            }
        );
    }

    #[test]
    fn the_reasons_name_the_case() {
        let asked = explain(true, true, true, true);
        assert_eq!(asked.gpu, Reason::Asked);
        assert_eq!(asked.cpu, Reason::Asked);
        let idle = explain(true, false, false, true);
        assert_eq!(idle.gpu, Reason::NotAsked);
        assert_eq!(idle.cpu, Reason::NotAsked);
        let no_gpu = explain(false, true, false, true);
        assert_eq!(no_gpu.gpu, Reason::NoGpuPath);
        assert_eq!(no_gpu.cpu, Reason::NoGpuPath);
        // A CPU request wins over the fallback as the reason.
        assert_eq!(explain(false, false, true, true).cpu, Reason::Asked);
    }
}
