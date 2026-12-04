//! Runs an external command with a hard timeout, output caps and cancellation.

use std::io::Read;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Per-stream capture cap. The rest is read and discarded so the child never blocks on a full pipe.
const CAPTURE_CAP: usize = 2 * 1024 * 1024;

#[derive(Debug)]
pub(crate) enum RunError {
    /// The program could not be started (missing, not executable, ...).
    Spawn(String),
    /// It did not finish in time and was killed.
    Timeout,
    /// The run was cancelled and the program was killed.
    Cancelled,
}

#[derive(Debug)]
pub(crate) struct Captured {
    /// `None` when the process was ended by a signal.
    pub code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
}

type Buf = Arc<Mutex<Vec<u8>>>;

fn drain<R: Read + Send + 'static>(mut r: R, buf: Buf) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || {
        let mut chunk = [0u8; 8192];
        loop {
            match r.read(&mut chunk) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    let mut b = buf.lock().unwrap_or_else(|e| e.into_inner());
                    let room = CAPTURE_CAP.saturating_sub(b.len());
                    b.extend_from_slice(&chunk[..n.min(room)]);
                }
            }
        }
    })
}

fn text(buf: &Buf) -> String {
    let b = buf.lock().unwrap_or_else(|e| e.into_inner());
    String::from_utf8_lossy(&b).into_owned()
}

#[cfg(windows)]
fn command(program: &Path) -> Command {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let mut c = Command::new(program);
    c.creation_flags(CREATE_NO_WINDOW);
    c
}

#[cfg(not(windows))]
fn command(program: &Path) -> Command {
    Command::new(program)
}

/// Runs `program args...`, waits at most `timeout`, kills it past that or when `cancel` is set.
pub(crate) fn run(
    program: &Path,
    args: &[&str],
    timeout: Duration,
    cancel: &AtomicBool,
) -> Result<Captured, RunError> {
    if cancel.load(SeqCst) {
        return Err(RunError::Cancelled);
    }
    let mut child = command(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| RunError::Spawn(e.to_string()))?;
    let (out, err): (Buf, Buf) = (Buf::default(), Buf::default());
    let readers: Vec<_> = [
        child.stdout.take().map(|s| drain(s, out.clone())),
        child.stderr.take().map(|s| drain(s, err.clone())),
    ]
    .into_iter()
    .flatten()
    .collect();

    let start = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(s)) => break Ok(s),
            Ok(None) => {}
            Err(e) => break Err(RunError::Spawn(e.to_string())),
        }
        let stop = if cancel.load(SeqCst) {
            Some(RunError::Cancelled)
        } else if start.elapsed() >= timeout {
            Some(RunError::Timeout)
        } else {
            None
        };
        if let Some(why) = stop {
            let _ = child.kill();
            let _ = child.wait();
            break Err(why);
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    // A grandchild may keep the pipes open after the child is gone (a shim that forked `sleep`):
    // give the readers a moment, then leave them to finish on their own.
    let grace = Instant::now();
    for r in readers {
        while !r.is_finished() && grace.elapsed() < Duration::from_millis(200) {
            std::thread::sleep(Duration::from_millis(2));
        }
        if r.is_finished() {
            let _ = r.join();
        }
    }
    let status = status?;
    Ok(Captured {
        code: status.code(),
        stdout: text(&out),
        stderr: text(&err),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn captures_output_and_exit_code() {
        let c = run(
            Path::new("/bin/sh"),
            &["-c", "echo hi; echo err >&2; exit 3"],
            Duration::from_secs(5),
            &AtomicBool::new(false),
        )
        .unwrap();
        assert_eq!(c.code, Some(3));
        assert_eq!(c.stdout.trim(), "hi");
        assert_eq!(c.stderr.trim(), "err");
    }

    #[cfg(unix)]
    #[test]
    fn a_hung_program_is_killed_at_the_timeout() {
        let t = Instant::now();
        let r = run(
            Path::new("/bin/sh"),
            &["-c", "exec sleep 30"],
            Duration::from_millis(300),
            &AtomicBool::new(false),
        );
        assert!(matches!(r, Err(RunError::Timeout)), "{r:?}");
        assert!(t.elapsed() < Duration::from_secs(3));
    }

    #[cfg(unix)]
    #[test]
    fn a_grandchild_holding_the_pipe_does_not_hold_us() {
        let t = Instant::now();
        let r = run(
            Path::new("/bin/sh"),
            &["-c", "sleep 30 & sleep 30"],
            Duration::from_millis(300),
            &AtomicBool::new(false),
        );
        assert!(matches!(r, Err(RunError::Timeout)));
        assert!(t.elapsed() < Duration::from_secs(3), "{:?}", t.elapsed());
    }

    #[cfg(unix)]
    #[test]
    fn cancel_kills_the_program() {
        let cancel = Arc::new(AtomicBool::new(false));
        let c2 = cancel.clone();
        let h = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(100));
            c2.store(true, SeqCst);
        });
        let t = Instant::now();
        let r = run(
            Path::new("/bin/sh"),
            &["-c", "exec sleep 30"],
            Duration::from_secs(20),
            &cancel,
        );
        h.join().unwrap();
        assert!(matches!(r, Err(RunError::Cancelled)));
        assert!(t.elapsed() < Duration::from_secs(3));
    }

    #[test]
    fn missing_program_is_a_spawn_error() {
        let r = run(
            Path::new("/nonexistent/ffmpeg"),
            &[],
            Duration::from_secs(1),
            &AtomicBool::new(false),
        );
        assert!(matches!(r, Err(RunError::Spawn(_))));
    }
}
