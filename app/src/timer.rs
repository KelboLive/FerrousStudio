//! The Windows multimedia timer resolution.
//!
//! By default Windows wakes sleeping threads on a ~15.6 ms tick (64 Hz), which
//! is coarser than both of Ferrous's deadlines: the render loop sleeps to a
//! 60 fps (16.7 ms) deadline and the audio thread sleeps 10 ms. A sleep can
//! therefore overshoot by up to a tick, missing frames even on an idle PC.
//!
//! `timeBeginPeriod(1)` raises the resolution to 1 ms for the whole process
//! until the matching `timeEndPeriod(1)`. As OBS and most desktop capture apps
//! do, Ferrous asks for it once at start-up rather than trying to track whether
//! a recording or stream is running: the engine live paths are reached from
//! `app.rs`, which this change deliberately does not touch. The cost of a 1 ms
//! timer is a slightly higher wake-up rate (a little more power on laptops),
//! which is a reasonable trade for not dropping frames.
//!
//! [`TimeResolution`] is an RAII guard: it is paired on normal exit and, since
//! the crate unwinds on panic, while the panic hook runs and the stack unwinds.

/// Keeps the process timer at 1 ms while alive, and restores Windows's default
/// when dropped. Creating it more than once is harmless: each guard pairs its
/// own `timeBeginPeriod` with a `timeEndPeriod`.
pub struct TimeResolution {
    /// `timeBeginPeriod` only needs to be undone when it succeeded.
    active: bool,
}

impl TimeResolution {
    /// Raises the timer resolution for this process. Safe to call off the main
    /// thread too, but the app calls it once in `main`.
    pub fn acquire() -> Self {
        #[cfg(windows)]
        {
            // SAFETY: `timeBeginPeriod` takes a plain u32 and has no pointer
            // arguments or lifetime requirements.
            let rc = unsafe { timeBeginPeriod(1) };
            if rc != 0 {
                log::warn!("could not raise the Windows timer resolution (timeBeginPeriod = {rc})");
            }
            Self { active: rc == 0 }
        }
        #[cfg(not(windows))]
        {
            Self { active: false }
        }
    }

    /// Restores the default resolution. Called by `Drop`, but `main` calls it
    /// explicitly before returning so the pair is visible at the exit point.
    pub fn release(&mut self) {
        if self.active {
            #[cfg(windows)]
            {
                // SAFETY: same contract as `timeBeginPeriod`; the period must
                // match the one passed to `timeBeginPeriod`.
                unsafe {
                    timeEndPeriod(1);
                }
            }
            self.active = false;
        }
    }
}

impl Drop for TimeResolution {
    fn drop(&mut self) {
        self.release();
    }
}

#[cfg(windows)]
#[link(name = "winmm")]
extern "system" {
    /// `MMRESULT timeBeginPeriod(UINT uPeriod)`; 0 (`TIMERR_NOERROR`) on success,
    /// 97 (`TIMERR_NOCANDO`) if the driver cannot honour the period.
    fn timeBeginPeriod(period: u32) -> u32;
    /// `MMRESULT timeEndPeriod(UINT uPeriod)`.
    fn timeEndPeriod(period: u32) -> u32;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn acquire_and_release_are_paired() {
        let mut guard = TimeResolution::acquire();
        guard.release();
        assert!(!guard.active, "release must clear the guard");
        // Dropping after an explicit release must not call timeEndPeriod twice.
        guard.release();
        drop(guard);
    }
}
