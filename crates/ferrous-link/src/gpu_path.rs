//! AUDIT-LINK-FULL C8/L9: keeping a hardware Link's pictures on the GPU is decided **per picture**.
//!
//! [`crate::mfdec`] decodes into a Direct3D texture and can publish it as a shared BGRA texture the
//! compositor draws without a read-back. That used to be a one-shot decision: a single failed
//! publication set a flag for the whole session, the adapter was fixed when the decoder was built,
//! and any [`crate::LinkReceiver::latest_frame`] call (a consumer that needs readable pixels)
//! cleared the process-wide preference for good.
//!
//! This module is that decision, made explicit and reversible:
//!
//! * [`GpuPath::wants_gpu`] is asked for **every picture**. A picture that cannot be published is
//!   read back into memory (the CPU path) and the next picture tries the GPU again.
//! * The retry schedule is [`retry_delay`]: the next picture, then 250 ms, 500 ms, 1 s and 2 s.
//!   [`MAX_CONSECUTIVE_FAILURES`] (six) failures in a row stop the attempts for the session - logged
//!   once, counted, and published through [`statuses`], never a silent permanent downgrade.
//! * The decoder's device is compared with the compositor's LUID for every picture. A mismatch (the
//!   engine could not answer when the decoder opened, or the compositor rebuilt its device on
//!   another adapter) is repaired at the next keyframe - [`GpuPath::rebuild_wanted`] - so nothing is
//!   pinned at build and no stale choice is ever held.
//! * The published counters are what the engine copies into its status: pictures on the GPU and in
//!   memory, slot-busy fallbacks (not a GPU fault), device failures, direct blits versus slot copies
//!   (L10), rebuilds, the next retry and the last error.
//!
//! # The poll rule
//!
//! [`crate::LinkReceiver::latest_frame`] takes a picture as pixels; when that picture is a shared
//! GPU one it cannot be converted there, so the poll clears the process-wide preference
//! (`crate::set_gpu_frames(None)`) and shows nothing for that tick. That is a **request for
//! pixels**, not the user's setting being switched off. The engine treats it as one: it notices the
//! preference was cleared while its own intent is still on, shows `"cpu-requested"`, and re-asserts
//! the adapter after [`crate::PIXELS_REQUEST_GRACE`], so the path comes back as soon as the consumer
//! stops asking. A poll that receives a picture which is already in memory never clears anything -
//! only a picture that had to be thrown away disables the path, and only for the grace.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};

use parking_lot::Mutex;

/// Consecutive failures after which the session stops trying the GPU path (see [`retry_delay`]).
pub const MAX_CONSECUTIVE_FAILURES: u32 = 6;

/// How long after a failure the GPU path is tried again, by the number of consecutive failures.
/// `None`: give up for the session. The first failure retries on the *next picture* - the common
/// case is a picture the ring could not take (that one is not counted, see [`GpuPath::slot_busy`]),
/// so the schedule only starts with a real device/driver failure.
fn retry_delay(consecutive: u32) -> Option<Duration> {
    match consecutive {
        1 => Some(Duration::ZERO),
        2 => Some(Duration::from_millis(250)),
        3 => Some(Duration::from_millis(500)),
        4 => Some(Duration::from_secs(1)),
        5 => Some(Duration::from_secs(2)),
        _ => None,
    }
}

/// The GPU picture path of one decoder, as the engine sees it (copied into its status).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GpuPathStatus {
    /// The adapter the decoder's device is on.
    pub adapter_luid: Option<i64>,
    /// `"off"` (not wanted: the setting is off or the compositor cannot take shared pictures),
    /// `"on"`, `"cooling"` (a publication failed; waiting for the retry), `"adapter-wait"` (the
    /// compositor draws on another adapter; the rebuild happens at the next keyframe) or
    /// `"gave-up"` (six failures in a row; memory until the compositor's device changes).
    pub state: &'static str,
    /// Failures in a row (0 after a picture that was published).
    pub consecutive_failures: u32,
    /// Device/publication failures over the session.
    pub failures: u64,
    /// Pictures not published because every ring slot was still held by a consumer. Not a GPU
    /// fault, does not count towards the give-up.
    pub slot_busy: u64,
    /// Pictures published as shared GPU textures, ones read back into memory, and of those, the ones
    /// that blitted straight into the ring slot (L10) versus the ones that had to copy.
    pub on_gpu: u64,
    pub in_memory: u64,
    pub direct: u64,
    pub copies: u64,
    /// The decoder's device was rebuilt on the compositor's adapter.
    pub rebuilds: u64,
    /// Milliseconds until the next attempt while `"cooling"`, else 0.
    pub retry_in_ms: u32,
    /// The last failure, as text.
    pub last_error: Option<String>,
}

/// One decoder's decision state. Cheap: a handful of counters and two instants.
#[derive(Debug)]
pub(crate) struct GpuPath {
    /// The adapter the decoder's own device is on.
    device: Option<i64>,
    consecutive: u32,
    /// Don't try the GPU path before this (the retry schedule).
    retry_at: Option<Instant>,
    /// The compositor wants this adapter and the decoder's device is elsewhere: rebuild at a keyframe.
    rebuild_to: Option<i64>,
    gave_up: bool,
    /// The compositor adapter a give-up happened on: a repair is not attempted again for it, while a
    /// different one is a new chance.
    gave_up_on: Option<i64>,
    failures: u64,
    slot_busy: u64,
    on_gpu: u64,
    in_memory: u64,
    direct: u64,
    copies: u64,
    rebuilds: u64,
    last_error: Option<String>,
}

impl GpuPath {
    pub(crate) fn new(device: Option<i64>) -> Self {
        Self {
            device,
            consecutive: 0,
            retry_at: None,
            rebuild_to: None,
            gave_up: false,
            gave_up_on: None,
            failures: 0,
            slot_busy: 0,
            on_gpu: 0,
            in_memory: 0,
            direct: 0,
            copies: 0,
            rebuilds: 0,
            last_error: None,
        }
    }

    /// The decoder's device was (re)built on `device`.
    pub(crate) fn set_device(&mut self, device: Option<i64>) {
        self.device = device;
    }

    /// Whether this picture should be published as a shared GPU picture. `want` is the compositor's
    /// adapter while it wants Link pictures kept on the GPU, `None` when it does not.
    pub(crate) fn wants_gpu(&mut self, want: Option<i64>, now: Instant) -> bool {
        let Some(want) = want else {
            // Not wanted (the setting is off, or a consumer asked for pixels): no rebuild is pending.
            self.rebuild_to = None;
            return false;
        };
        // The adapter comes first: a different compositor device is a new chance, even after a
        // give-up, and a stale choice is never kept. A repair waits for a keyframe; while a
        // failure's backoff runs, or once this very adapter has been given up on, it is not asked
        // for again - a rebuild every keyframe would not be a retry schedule.
        if self.device != Some(want) {
            let cooling = self.retry_at.is_some_and(|at| now < at);
            if !cooling && self.gave_up_on != Some(want) {
                self.rebuild_to = Some(want);
            }
            return false;
        }
        if self.gave_up {
            return false;
        }
        !self.retry_at.is_some_and(|at| now < at)
    }

    /// The adapter the decoder's device must be rebuilt on, while that is pending.
    pub(crate) fn rebuild_wanted(&self) -> Option<i64> {
        self.rebuild_to
    }

    /// A picture was published on the GPU. `direct`: it blitted straight into the ring slot (L10)
    /// rather than into a private texture that the ring then copied.
    pub(crate) fn published(&mut self, direct: bool) {
        self.consecutive = 0;
        self.retry_at = None;
        self.on_gpu += 1;
        if direct {
            self.direct += 1;
        } else {
            self.copies += 1;
        }
    }

    /// A picture was read back into memory.
    pub(crate) fn in_memory(&mut self) {
        self.in_memory += 1;
    }

    /// Every ring slot is still referenced by a consumer: this picture goes to memory, the next one
    /// tries again, and nothing about the GPU path is considered broken.
    pub(crate) fn slot_busy(&mut self) {
        self.slot_busy += 1;
    }

    /// Publishing (or rebuilding) failed. Counts towards the give-up on [`retry_delay`]'s schedule.
    pub(crate) fn failed(&mut self, now: Instant, why: String) {
        self.failures += 1;
        self.consecutive = self.consecutive.saturating_add(1);
        self.last_error = Some(why);
        match retry_delay(self.consecutive) {
            Some(delay) if delay.is_zero() => {
                self.rebuild_to = None;
                self.retry_at = None;
            }
            Some(delay) => {
                self.rebuild_to = None;
                self.retry_at = Some(now + delay);
            }
            None => {
                // Given up: on this adapter, so a repair is not attempted again for it every
                // keyframe; a different compositor adapter is still a new chance (`wants_gpu`).
                self.gave_up_on = self.rebuild_to.or(self.device);
                self.rebuild_to = None;
                self.retry_at = None;
                self.gave_up = true;
            }
        }
    }

    /// The device was rebuilt, on the compositor's adapter when `luid` matches it. That is a new
    /// chance: the consecutive counter and a give-up are cleared.
    pub(crate) fn rebuilt(&mut self, luid: Option<i64>) {
        self.device = luid;
        self.rebuild_to = None;
        self.consecutive = 0;
        self.retry_at = None;
        self.gave_up = false;
        self.gave_up_on = None;
        self.rebuilds += 1;
    }

    /// This picture's outcome, for the engine.
    pub(crate) fn status(&self, want: Option<i64>, now: Instant) -> GpuPathStatus {
        let state = if self.gave_up {
            "gave-up"
        } else if want.is_none() {
            "off"
        } else if want != self.device {
            "adapter-wait"
        } else if self.retry_at.is_some_and(|at| now < at) {
            "cooling"
        } else {
            "on"
        };
        GpuPathStatus {
            adapter_luid: self.device,
            state,
            consecutive_failures: self.consecutive,
            failures: self.failures,
            slot_busy: self.slot_busy,
            on_gpu: self.on_gpu,
            in_memory: self.in_memory,
            direct: self.direct,
            copies: self.copies,
            rebuilds: self.rebuilds,
            retry_in_ms: self
                .retry_at
                .map(|at| at.saturating_duration_since(now).as_millis() as u32)
                .unwrap_or(0),
            last_error: self.last_error.clone(),
        }
    }

    /// Whether the session has stopped trying (see [`MAX_CONSECUTIVE_FAILURES`]).
    pub(crate) fn gave_up(&self) -> bool {
        self.gave_up
    }

    /// The failures in a row, for a log line.
    pub(crate) fn consecutive(&self) -> u32 {
        self.consecutive
    }
}

/// Forces the pre-L10 copy path (`Mode::Copy` in [`crate::mfdec`]) for GPU pictures made from now on:
/// the video processor converts into a private BGRA texture and the ring copies it into the slot.
///
/// This is a **measurement switch**, not a setting: `link_gpu_bench ab` uses it to price the copy
/// instead of assuming it, and it is the A/B for a driver that refuses a video-processor output view
/// on a shared texture. It is read when a decoder's conversion objects are made, so an existing
/// decoder keeps what it has until it is built again.
pub fn force_copy_path(on: bool) {
    COPY_PATH.store(on, Ordering::Relaxed);
}

/// Whether the copy path was forced (read by `mfdec`'s `GpuOut::new`).
pub(crate) fn copy_path_forced() -> bool {
    COPY_PATH.load(Ordering::Relaxed)
}

static COPY_PATH: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// The live decoders' GPU paths, for the engine's status (`EngineStatus::link_gpu`). Prunes the ones
/// whose decoder is gone; empty when no hardware Link is decoding.
pub fn statuses() -> Vec<GpuPathStatus> {
    let now = Instant::now();
    let want = crate::gpu_frames();
    let mut live = LIVE.lock();
    live.retain(|(_, weak)| weak.strong_count() > 0);
    live.iter()
        .filter_map(|(_, weak)| weak.upgrade())
        .map(|path| path.lock().status(want, now))
        .collect()
}

/// Registers one decoder's path; the entry disappears with the decoder (the weak reference).
pub(crate) fn register(path: &Arc<Mutex<GpuPath>>) {
    let mut live = LIVE.lock();
    live.retain(|(_, weak)| weak.strong_count() > 0);
    live.push((
        NEXT_ID.fetch_add(1, Ordering::Relaxed),
        Arc::downgrade(path),
    ));
}

static NEXT_ID: AtomicU64 = AtomicU64::new(1);
static LIVE: Mutex<Vec<(u64, Weak<Mutex<GpuPath>>)>> = Mutex::new(Vec::new());

#[cfg(test)]
mod tests {
    use super::*;

    const WANT: Option<i64> = Some(7);

    fn path() -> GpuPath {
        GpuPath::new(WANT)
    }

    #[test]
    fn a_failed_picture_falls_back_and_the_next_one_tries_again() {
        let mut p = path();
        let t0 = Instant::now();
        assert!(p.wants_gpu(WANT, t0), "a healthy path publishes");
        p.failed(t0, "blit failed".into());
        // The picture that failed goes to memory (the caller reads it back); the *next* picture tries
        // the GPU again at once - the first failure's retry is the very next picture.
        assert!(p.wants_gpu(WANT, t0), "the next picture retries at once");
        assert_eq!(p.status(WANT, t0).state, "on");
        assert_eq!(p.status(WANT, t0).consecutive_failures, 1);
        // A second failure in a row spaces the retries out.
        p.failed(t0, "again".into());
        assert!(!p.wants_gpu(WANT, t0 + Duration::from_millis(249)));
        assert!(p.wants_gpu(WANT, t0 + Duration::from_millis(250)));
    }

    #[test]
    fn the_retry_schedule_is_next_picture_then_250_500_1000_2000_then_give_up() {
        let mut p = path();
        let t0 = Instant::now();
        let expected = [
            Duration::ZERO,
            Duration::from_millis(250),
            Duration::from_millis(500),
            Duration::from_secs(1),
            Duration::from_secs(2),
        ];
        for (i, delay) in expected.into_iter().enumerate() {
            let now = t0 + Duration::from_secs(100 * i as u64);
            p.failed(now, format!("failure {}", i + 1));
            assert_eq!(p.consecutive(), i as u32 + 1);
            // Blocked for exactly the schedule's delay ...
            if !delay.is_zero() {
                assert!(!p.wants_gpu(WANT, now + delay - Duration::from_millis(1)));
                assert_eq!(p.status(WANT, now).state, "cooling");
            }
            assert!(p.wants_gpu(WANT, now + delay), "retry {} is due", i + 1);
        }
        // The sixth in a row gives up for the session, with the counter and the state.
        let last = t0 + Duration::from_secs(500);
        p.failed(last, "six".into());
        assert!(p.gave_up());
        assert_eq!(p.consecutive(), MAX_CONSECUTIVE_FAILURES);
        assert!(!p.wants_gpu(WANT, last + Duration::from_secs(60)));
        let st = p.status(WANT, last + Duration::from_secs(60));
        assert_eq!(st.state, "gave-up");
        assert_eq!(st.consecutive_failures, MAX_CONSECUTIVE_FAILURES);
        assert_eq!(st.failures, 6);
        assert_eq!(st.last_error.as_deref(), Some("six"));
    }

    #[test]
    fn a_successful_retry_clears_the_counter_and_a_new_adapter_is_a_new_chance() {
        let mut p = path();
        let t0 = Instant::now();
        for i in 0..MAX_CONSECUTIVE_FAILURES {
            p.failed(t0 + Duration::from_secs(i as u64), "broken".into());
        }
        assert!(p.gave_up());
        // The compositor rebuilds its device on another adapter: the decoder rebuilds onto it and
        // the path starts over instead of staying dead for the rest of the session.
        assert!(!p.wants_gpu(Some(9), t0 + Duration::from_secs(10)));
        assert_eq!(p.rebuild_wanted(), Some(9));
        p.rebuilt(Some(9));
        assert!(!p.gave_up());
        assert_eq!(p.consecutive(), 0);
        assert!(p.wants_gpu(Some(9), t0 + Duration::from_secs(11)));
        // One good picture also clears the counter after a single failure.
        p.failed(t0 + Duration::from_secs(12), "one".into());
        p.published(true);
        assert_eq!(p.status(WANT, t0).consecutive_failures, 0);
        let st = p.status(Some(9), t0 + Duration::from_secs(13));
        assert_eq!(st.state, "on");
        assert_eq!(st.on_gpu, 1);
        assert_eq!(st.direct, 1);
        assert_eq!(st.copies, 0);
        assert_eq!(st.rebuilds, 1);
    }

    #[test]
    fn a_held_slot_is_not_a_failure_and_a_poll_on_a_memory_picture_does_not_disable_the_path() {
        let mut p = path();
        let t0 = Instant::now();
        // Every ring slot referenced by a consumer: this picture goes to memory, the next tries.
        for _ in 0..20 {
            assert!(p.wants_gpu(WANT, t0));
            p.slot_busy();
        }
        let st = p.status(WANT, t0);
        assert_eq!(st.slot_busy, 20);
        assert_eq!(st.consecutive_failures, 0);
        assert_eq!(st.failures, 0);
        assert_eq!(st.state, "on");
        // The setting going off is the only thing that turns the state off, and it comes back with
        // the setting (nothing latched it).
        assert!(!p.wants_gpu(None, t0));
        assert_eq!(p.status(None, t0).state, "off");
        assert!(p.wants_gpu(WANT, t0));
        assert_eq!(p.status(WANT, t0).state, "on");
        // A picture already in memory is a plain read-back, not a GPU failure.
        assert_eq!(p.status(WANT, t0).failures, 0);
    }

    #[test]
    fn an_adapter_mismatch_asks_for_the_compositors_luid_and_re_checks_after_a_rebuild() {
        // The decoder opened before the compositor answered: its device is on adapter 3.
        let mut p = GpuPath::new(Some(3));
        let t0 = Instant::now();
        // The compositor wants 7: the picture goes to memory and a rebuild is asked for.
        assert!(!p.wants_gpu(Some(7), t0));
        assert_eq!(p.rebuild_wanted(), Some(7));
        assert_eq!(p.status(Some(7), t0).state, "adapter-wait");
        // At the next keyframe the decoder rebuilds on 7.
        p.rebuilt(Some(7));
        assert!(p.wants_gpu(Some(7), t0));
        assert_eq!(p.rebuild_wanted(), None);
        // The compositor's device is lost and rebuilt on adapter 11: the stale choice is not kept.
        assert!(!p.wants_gpu(Some(11), t0 + Duration::from_secs(60)));
        assert_eq!(p.rebuild_wanted(), Some(11));
        p.rebuilt(Some(11));
        assert!(p.wants_gpu(Some(11), t0 + Duration::from_secs(60)));
        assert_eq!(p.status(Some(11), t0).rebuilds, 2);

        // An adapter that cannot be reached is not repaired every keyframe: six failures give up on
        // it, and from then on the mismatch asks for nothing - while another adapter still does.
        let mut p = GpuPath::new(Some(3));
        for i in 0..MAX_CONSECUTIVE_FAILURES {
            // Well past every retry step, so each round asks for the repair again.
            let now = t0 + Duration::from_secs(100 + 10 * u64::from(i));
            assert!(!p.wants_gpu(Some(7), now));
            assert_eq!(p.rebuild_wanted(), Some(7));
            p.failed(now, "no adapter with that LUID".into());
        }
        assert!(p.gave_up());
        for _ in 0..5 {
            assert!(!p.wants_gpu(Some(7), t0 + Duration::from_secs(200)));
            assert_eq!(
                p.rebuild_wanted(),
                None,
                "no rebuild loop for a dead adapter"
            );
        }
        assert!(!p.wants_gpu(Some(11), t0 + Duration::from_secs(200)));
        assert_eq!(
            p.rebuild_wanted(),
            Some(11),
            "a different compositor adapter is still a new chance"
        );
    }

    #[test]
    fn statuses_lists_live_decoders_only() {
        let live = Arc::new(Mutex::new(GpuPath::new(Some(4))));
        register(&live);
        let n = statuses()
            .iter()
            .filter(|s| s.adapter_luid == Some(4))
            .count();
        assert_eq!(n, 1, "the registered path is published");
        drop(live);
        assert!(
            statuses().iter().all(|s| s.adapter_luid != Some(4)),
            "a dropped decoder disappears from the status"
        );
    }
}
