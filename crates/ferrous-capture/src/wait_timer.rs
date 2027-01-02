//! A timer that is exact to well under a millisecond, for a thread that has to do something at a
//! moment of its own choosing. Windows' ordinary timers and sleeps round to 10-16 ms.

use std::time::Instant;

use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::System::Threading::{
    CreateWaitableTimerExW, SetWaitableTimer, WaitForSingleObject,
    CREATE_WAITABLE_TIMER_HIGH_RESOLUTION, TIMER_ALL_ACCESS,
};

/// An auto-reset high-resolution waitable timer (Windows 10 version 1803 and later).
pub(crate) struct WaitTimer {
    handle: HANDLE,
}

// SAFETY: a timer handle belongs to the process, not to a thread: any thread may set it or wait on it.
unsafe impl Send for WaitTimer {}
// SAFETY: as above; the kernel serialises the calls.
unsafe impl Sync for WaitTimer {}

impl WaitTimer {
    pub(crate) fn new() -> Option<Self> {
        // SAFETY: anonymous, process-local timer; closed in `Drop`.
        let handle = unsafe {
            CreateWaitableTimerExW(
                None,
                windows::core::PCWSTR::null(),
                CREATE_WAITABLE_TIMER_HIGH_RESOLUTION,
                TIMER_ALL_ACCESS.0,
            )
        }
        .ok()?;
        Some(Self { handle })
    }

    /// The handle to wait on, signalled once each time the timer runs out.
    pub(crate) fn handle(&self) -> HANDLE {
        self.handle
    }

    /// Makes the timer run out at `deadline` (at once if it has passed), replacing an earlier one.
    pub(crate) fn arm(&self, deadline: Instant) -> bool {
        let remaining = deadline.saturating_duration_since(Instant::now());
        let due = -((remaining.as_nanos() / 100).max(1) as i64);
        // SAFETY: the timer handle is valid for the guard's lifetime; no completion routine is used.
        unsafe { SetWaitableTimer(self.handle, &due, 0, None, None, false) }.is_ok()
    }

    pub(crate) fn wait_until(&self, deadline: Instant) {
        let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
            return;
        };
        if self.arm(deadline) {
            // SAFETY: a valid handle; the timer signals at the due time.
            unsafe { WaitForSingleObject(self.handle, u32::MAX) };
        } else {
            std::thread::sleep(remaining);
        }
    }
}

impl Drop for WaitTimer {
    fn drop(&mut self) {
        // SAFETY: the handle was created above and is closed only here.
        unsafe {
            let _ = CloseHandle(self.handle);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn it_runs_out_at_the_moment_asked_for_and_a_new_moment_replaces_the_old() {
        let timer = WaitTimer::new().expect("Windows 10 1803 or later");
        let start = Instant::now();
        assert!(timer.arm(start + Duration::from_secs(60)));
        timer.wait_until(start + Duration::from_millis(5));
        let took = start.elapsed();
        assert!(took >= Duration::from_micros(4_900), "{took:?}");
        assert!(took < Duration::from_secs(5), "{took:?}");
        // A moment that has passed runs out at once instead of never.
        assert!(timer.arm(start));
        // SAFETY: a valid handle and a bounded wait.
        let signalled = unsafe { WaitForSingleObject(timer.handle(), 5_000) };
        assert_eq!(signalled.0, 0);
    }
}
