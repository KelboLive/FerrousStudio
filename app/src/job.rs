//! One Windows job object for the whole program, so the helpers Ferrous starts cannot outlive it.
//!
//! Every spawn site already cleans up after itself on the normal paths (the output drops its
//! FFmpeg, the plugin host is stopped, the browser dock is released). A fast exit skips all of
//! that: an encoder or an obs-host keeps running with a dead parent, holding the camera, the
//! capture API and the output file — and `docs/archive/wip/leak/ANALYSIS.md` §3 (candidate C3) recommends
//! exactly this fix. Putting *this* process in a job with `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE` covers every
//! child at once: they inherit the job when they are created, and Windows ends them all when this
//! process exits and its last handle to the job closes, including an exit through a crash or Task
//! Manager.
//!
//! On Windows 8 and later job objects nest, so a launcher that already put Ferrous in a job (an
//! IDE's terminal, a packaged-app wrapper, a debugger) does not stand in the way: our job is added
//! inside theirs. Where nesting is refused — an outer job with UI restrictions, say — the
//! assignment fails, we log it, and the program carries on exactly as before.

/// `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`: end every process in the job when its last handle closes,
/// which for us is when this process exits.
const KILL_ON_JOB_CLOSE: u32 = 0x0000_2000;

/// The flags the cleanup job is created with.
///
/// `JOB_OBJECT_LIMIT_SILENT_BREAKAWAY_OK` is deliberately absent: it would make every child leave
/// the job the moment it is created, so the job would stop being the net around FFmpeg, obs-host
/// and the browser docks that it exists to be. A tool that genuinely needs to survive Ferrous has
/// to ask for that with `CREATE_BREAKAWAY_FROM_JOB` (nothing here does) rather than have the job
/// weakened for everything that is spawned.
#[cfg_attr(not(windows), allow(dead_code))]
fn limit_flags() -> u32 {
    KILL_ON_JOB_CLOSE
}

/// Puts this process in a kill-on-close job object. Call once, early in `main`, after logging is up
/// and before anything spawns a helper. Calling it again is a no-op.
pub fn install_kill_on_exit() {
    #[cfg(windows)]
    install_windows();
}

#[cfg(windows)]
fn install_windows() {
    use std::ffi::c_void;
    use std::sync::OnceLock;
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
        SetInformationJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JOB_OBJECT_LIMIT,
    };
    use windows::Win32::System::Threading::GetCurrentProcess;

    // The handle must stay open for as long as the program runs: closing it ends the job, and this
    // process is a member, so closing it early would kill us on the spot. The static keeps the
    // value for the lifetime of the process; the kernel releases the handle at exit, and that is
    // the signal that ends the helpers.
    static JOB: OnceLock<isize> = OnceLock::new();
    if JOB.get().is_some() {
        return;
    }

    let job = match unsafe { CreateJobObjectW(None, windows::core::PCWSTR::null()) } {
        Ok(job) => job,
        Err(e) => {
            log::warn!("couldn't create the job that cleans up helper processes: {e}");
            return;
        }
    };

    let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
    info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT(limit_flags());
    let set = unsafe {
        SetInformationJobObject(
            job,
            JobObjectExtendedLimitInformation,
            &info as *const _ as *const c_void,
            std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
        )
    };
    if let Err(e) = set {
        log::warn!("couldn't arm the helper cleanup job: {e}");
        let _ = unsafe { CloseHandle(job) };
        return;
    }

    if let Err(e) = unsafe { AssignProcessToJobObject(job, GetCurrentProcess()) } {
        // Usually means this process is already in a job that does not allow nesting. Helpers then
        // fall back to whatever cleanup they did before; the app itself is unaffected.
        log::warn!("couldn't join the helper cleanup job, helpers may outlive a crash: {e}");
        let _ = unsafe { CloseHandle(job) };
        return;
    }

    let _ = JOB.set(job.0 as isize);
    log::debug!("helper cleanup job installed: children end with Ferrous");
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `JOB_OBJECT_LIMIT_SILENT_BREAKAWAY_OK`, which must never be part of the job's flags.
    const SILENT_BREAKAWAY_OK: u32 = 0x0000_1000;

    #[test]
    fn helpers_are_killed_and_cannot_leave_the_job() {
        let flags = limit_flags();
        assert_eq!(
            flags & KILL_ON_JOB_CLOSE,
            KILL_ON_JOB_CLOSE,
            "the job has to kill its processes when Ferrous exits"
        );
        assert_eq!(
            flags & SILENT_BREAKAWAY_OK,
            0,
            "silent breakaway would let every child escape the job"
        );
    }

    #[cfg(windows)]
    #[test]
    fn flags_match_the_windows_constants() {
        use windows::Win32::System::JobObjects::{
            JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE, JOB_OBJECT_LIMIT_SILENT_BREAKAWAY_OK,
        };
        assert_eq!(limit_flags(), JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE.0);
        assert_eq!(limit_flags() & JOB_OBJECT_LIMIT_SILENT_BREAKAWAY_OK.0, 0);
    }
}
