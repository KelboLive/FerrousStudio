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

/// `JOB_OBJECT_LIMIT_BREAKAWAY_OK`: a child started with `CREATE_BREAKAWAY_FROM_JOB` may leave.
#[cfg_attr(not(windows), allow(dead_code))]
const BREAKAWAY_OK: u32 = 0x0000_0800;

/// The flags the cleanup job is created with.
///
/// `JOB_OBJECT_LIMIT_SILENT_BREAKAWAY_OK` is deliberately absent: it would make every child leave
/// the job the moment it is created, so the job would stop being the net around FFmpeg, obs-host
/// and the browser docks that it exists to be. The one helper that has to survive Ferrous, the one
/// that installs an update, is started through [`spawn_outlives_us`] rather than have the job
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

/// Starts `command` with no console window, outside the job, so it goes on after Ferrous exits.
/// The job lets a child leave only while this one is being created.
pub fn spawn_outlives_us(
    command: &mut std::process::Command,
) -> std::io::Result<std::process::Child> {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt as _;
        use windows::Win32::Foundation::HANDLE;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        const CREATE_BREAKAWAY_FROM_JOB: u32 = 0x0100_0000;
        if let Some(job) = JOB.get() {
            let job = HANDLE(*job as *mut std::ffi::c_void);
            set_limits(job, limit_flags() | BREAKAWAY_OK).map_err(std::io::Error::other)?;
            command.creation_flags(CREATE_NO_WINDOW | CREATE_BREAKAWAY_FROM_JOB);
            let child = command.spawn();
            if let Err(e) = set_limits(job, limit_flags()) {
                log::warn!("couldn't close the helper cleanup job again: {e}");
            }
            return child;
        }
        command.creation_flags(CREATE_NO_WINDOW);
    }
    command.spawn()
}

/// The handle must stay open for as long as the program runs: closing it ends the job, and this
/// process is a member, so closing it early would kill us on the spot. The static keeps the value
/// for the lifetime of the process; the kernel releases the handle at exit, and that is the signal
/// that ends the helpers.
#[cfg(windows)]
static JOB: std::sync::OnceLock<isize> = std::sync::OnceLock::new();

#[cfg(windows)]
fn set_limits(job: windows::Win32::Foundation::HANDLE, flags: u32) -> windows::core::Result<()> {
    use windows::Win32::System::JobObjects::{
        JobObjectExtendedLimitInformation, SetInformationJobObject,
        JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JOB_OBJECT_LIMIT,
    };
    let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
    info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT(flags);
    // SAFETY: `info` is the structure this information class names, and outlives the call.
    unsafe {
        SetInformationJobObject(
            job,
            JobObjectExtendedLimitInformation,
            &info as *const _ as *const std::ffi::c_void,
            std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
        )
    }
}

#[cfg(windows)]
fn install_windows() {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::JobObjects::{AssignProcessToJobObject, CreateJobObjectW};
    use windows::Win32::System::Threading::GetCurrentProcess;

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

    if let Err(e) = set_limits(job, limit_flags()) {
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
        assert_eq!(flags & BREAKAWAY_OK, 0, "only the update helper may leave");
    }

    /// The update helper used to be killed with the app it was waiting for.
    #[cfg(windows)]
    #[test]
    fn only_the_update_helper_leaves_the_job() {
        use std::os::windows::io::AsRawHandle as _;
        use windows::Win32::Foundation::HANDLE;
        use windows::Win32::System::JobObjects::IsProcessInJob;
        install_kill_on_exit();
        let Some(job) = JOB.get() else {
            println!("no job on this PC: nothing to leave");
            return;
        };
        let job = HANDLE(*job as *mut std::ffi::c_void);
        let command = || {
            let mut c = std::process::Command::new("ping");
            c.args(["-n", "30", "127.0.0.1"])
                .stdout(std::process::Stdio::null());
            c
        };
        let in_job = |child: &std::process::Child| {
            let mut inside = windows::core::BOOL::default();
            // SAFETY: both handles are open, and `inside` is writable storage.
            unsafe { IsProcessInJob(HANDLE(child.as_raw_handle()), Some(job), &mut inside) }
                .expect("job membership");
            inside.as_bool()
        };
        let mut before = command().spawn().expect("an ordinary helper");
        let mut update = spawn_outlives_us(&mut command()).expect("the update helper");
        let mut after = command().spawn().expect("an ordinary helper");
        let inside = [in_job(&before), in_job(&update), in_job(&after)];
        for child in [&mut before, &mut update, &mut after] {
            let _ = child.kill();
            let _ = child.wait();
        }
        assert_eq!(inside, [true, false, true]);
    }

    #[cfg(windows)]
    #[test]
    fn flags_match_the_windows_constants() {
        use windows::Win32::System::JobObjects::{
            JOB_OBJECT_LIMIT_BREAKAWAY_OK, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
            JOB_OBJECT_LIMIT_SILENT_BREAKAWAY_OK,
        };
        assert_eq!(limit_flags(), JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE.0);
        assert_eq!(BREAKAWAY_OK, JOB_OBJECT_LIMIT_BREAKAWAY_OK.0);
        assert_eq!(limit_flags() & JOB_OBJECT_LIMIT_SILENT_BREAKAWAY_OK.0, 0);
    }
}
