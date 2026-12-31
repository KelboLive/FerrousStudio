//! Finding out which encoders actually work on this PC.
//!
//! FFmpeg builds list NVENC/QSV/AMF even when the hardware is absent, so
//! every listed encoder gets a tiny real test encode before it's offered.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, SystemTime};

use crate::catalog::{EncoderInfo, ENCODERS};
use crate::ffmpeg;

/// Result of test-encoding every catalog encoder with this FFmpeg.
#[derive(Clone, Debug)]
pub struct ProbeResult {
    pub ffmpeg_version: String,
    /// Encoders that passed a test encode, in catalog order.
    pub working: Vec<&'static EncoderInfo>,
    /// Encoders FFmpeg lists but which failed the test (e.g. no GPU), with reason.
    pub failed: Vec<(&'static EncoderInfo, String)>,
    pub audio: AudioSupport,
}

impl ProbeResult {
    /// Whether this FFmpeg build does not even list `encoder` (E13).
    ///
    /// That is the one *definitive* negative: the name is in neither list, so no settings can make
    /// it encode. A listing that failed its test encode is not definitive (the GPU may have been
    /// busy with another encoder, or a concurrent-session limit was hit), so it is left to the
    /// output's own start to report.
    pub fn is_absent(&self, encoder: &str) -> bool {
        !self.working.iter().any(|e| e.name == encoder)
            && !self.failed.iter().any(|(e, _)| e.name == encoder)
    }

    /// Why `encoder` failed its test encode, when it did.
    pub fn failed_reason(&self, encoder: &str) -> Option<&str> {
        self.failed
            .iter()
            .find(|(e, _)| e.name == encoder)
            .map(|(_, why)| why.as_str())
    }
}

/// Which audio codecs this FFmpeg build supports.
#[derive(Clone, Debug, Default)]
pub struct AudioSupport {
    pub opus: bool,
    pub flac: bool,
}

/// Parses `ffmpeg -encoders` output into a set of encoder names.
pub fn parse_encoder_list(text: &str) -> HashSet<String> {
    let mut names = HashSet::new();
    let mut in_table = false;
    for line in text.lines() {
        if line.trim_start().starts_with("------") {
            in_table = true;
            continue;
        }
        if !in_table {
            continue;
        }
        let mut parts = line.split_whitespace();
        let (Some(flags), Some(name)) = (parts.next(), parts.next()) else {
            continue;
        };
        // The table header row is `V..... = Video`: six flag characters and a name of `=`. Require an
        // identifier name so the header is not parsed as an encoder.
        if flags.len() == 6 && name.starts_with(|c: char| c.is_alphanumeric() || c == '_') {
            names.insert(name.to_string());
        }
    }
    names
}

fn test_encode(ffmpeg_path: &Path, enc: &EncoderInfo) -> Result<(), String> {
    let pix_fmt = if enc.vendor.is_hardware() {
        "nv12"
    } else {
        "yuv420p"
    };
    let mut cmd = ffmpeg::command(ffmpeg_path);
    cmd.args(["-hide_banner", "-loglevel", "error"]);
    let hw = crate::args::hw_upload(enc.name);
    if let Some((global, _)) = &hw {
        cmd.args(global);
    }
    cmd.args(["-f", "lavfi", "-i", "color=c=black:s=640x360:r=30:d=0.2"]);
    match &hw {
        Some((_, upload)) => cmd.args(["-vf", &format!("format={pix_fmt},{upload}")]),
        None => cmd.args(["-pix_fmt", pix_fmt]),
    };
    let out = cmd
        .args(["-c:v", enc.name, "-frames:v", "5", "-f", "null", "-"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .output()
        .map_err(|e| e.to_string())?;
    if out.status.success() {
        Ok(())
    } else {
        let err = String::from_utf8_lossy(&out.stderr);
        Err(err
            .lines()
            .last()
            .unwrap_or("encoder failed")
            .trim()
            .to_string())
    }
}

/// Lists and test-encodes everything in the catalog. Takes a second or two;
/// run it off the UI thread.
pub fn probe(ffmpeg_path: &Path) -> anyhow::Result<ProbeResult> {
    let ffmpeg_version = ffmpeg::version(ffmpeg_path)?;
    let out = ffmpeg::command(ffmpeg_path)
        .args(["-hide_banner", "-encoders"])
        .stdin(Stdio::null())
        .output()?;
    let listed = parse_encoder_list(&String::from_utf8_lossy(&out.stdout));

    let candidates: Vec<&'static EncoderInfo> = ENCODERS
        .iter()
        .filter(|e| listed.contains(e.name))
        .collect();

    // Hardware sessions are limited on consumer GPUs, so run tests per vendor
    // in parallel but encoders of the same vendor sequentially.
    let mut by_vendor: Vec<Vec<&'static EncoderInfo>> = Vec::new();
    for enc in &candidates {
        match by_vendor.iter_mut().find(|g| g[0].vendor == enc.vendor) {
            Some(g) => g.push(enc),
            None => by_vendor.push(vec![enc]),
        }
    }
    // Keep the vendor→encoders mapping so a panicked probe thread's encoders can be recorded as
    // failed (untested) rather than silently dropped — a dropped vendor would leave its encoders in
    // neither list, which `is_absent` reads as the one *definitive* negative.
    let groups: Vec<Vec<&'static EncoderInfo>> = by_vendor.clone();
    let results: Vec<(&'static EncoderInfo, Result<(), String>)> = thread::scope(|s| {
        let handles: Vec<_> = by_vendor
            .into_iter()
            .map(|group| {
                s.spawn(move || {
                    group
                        .into_iter()
                        .map(|e| (e, test_encode(ffmpeg_path, e)))
                        .collect::<Vec<_>>()
                })
            })
            .collect();
        let mut out = Vec::new();
        for (handle, group) in handles.into_iter().zip(groups) {
            match handle.join() {
                Ok(pairs) => out.extend(pairs),
                Err(_) => out.extend(
                    group
                        .into_iter()
                        .map(|e| (e, Err("the probe thread panicked".to_string()))),
                ),
            }
        }
        out
    });

    let mut working = Vec::new();
    let mut failed = Vec::new();
    for enc in ENCODERS {
        if let Some((_, r)) = results.iter().find(|(e, _)| e.name == enc.name) {
            match r {
                Ok(()) => working.push(enc),
                Err(why) => failed.push((enc, why.clone())),
            }
        }
    }

    Ok(ProbeResult {
        ffmpeg_version,
        working,
        failed,
        audio: AudioSupport {
            opus: listed.contains("libopus"),
            flac: listed.contains("flac"),
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_encoder_table() {
        let text = "Encoders:\n V..... = Video\n ------\n V....D libx264              libx264 H.264\n V....D h264_nvenc           NVIDIA NVENC\n A....D aac                  AAC\n";
        let set = parse_encoder_list(text);
        assert!(set.contains("libx264"));
        assert!(set.contains("h264_nvenc"));
        assert!(set.contains("aac"));
        assert!(!set.contains("V....."));
    }
}

// -------------------------------------------------------------------------------------------------
// The cached, background probe (E13)
//
// `probe()` costs a process for `-encoders` plus one test encode per candidate encoder: a second or
// two on this machine. A first start must not pay it. The engine kicks the probe at startup and the
// start path only ever *reads* the verdict, so the first start is as fast as the second. A caller
// that genuinely needs the answer now (the settings panel, autotune) can wait, bounded.
// -------------------------------------------------------------------------------------------------

/// How long a caller that needs the verdict waits for a probe that is already running (E13).
///
/// The measured probe is ~1 s cold; this bound exists so a wedged FFmpeg cannot hang the settings
/// panel: on expiry the caller shows its "still checking" state and the probe finishes in the
/// background.
pub const PROBE_WAIT: Duration = Duration::from_secs(2);

/// What makes this FFmpeg binary a different probe target: its canonical path, size and
/// modification time.
///
/// A file replaced in place by an update changes both, which invalidates the cache. The probe also
/// records the FFmpeg version string, so a log can tell which binary produced a verdict.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Fingerprint {
    path: PathBuf,
    len: u64,
    modified: Option<SystemTime>,
}

impl Fingerprint {
    /// Identity of the FFmpeg binary at `ffmpeg`, for cache invalidation.
    pub fn of(ffmpeg: &Path) -> Self {
        let canonical = std::fs::canonicalize(ffmpeg).unwrap_or_else(|_| ffmpeg.to_path_buf());
        let meta = std::fs::metadata(ffmpeg).ok();
        Self {
            path: canonical,
            len: meta.as_ref().map_or(0, |m| m.len()),
            modified: meta.and_then(|m| m.modified().ok()),
        }
    }

    /// The path as the caller named it, for messages.
    pub fn display(&self) -> String {
        self.path.display().to_string()
    }
}

enum SlotState {
    Running,
    Done(Arc<ProbeResult>),
    Failed(String),
}

/// One background probe for one binary. Cheap to clone via `Arc`.
pub struct ProbeHandle {
    fingerprint: Fingerprint,
    state: Mutex<SlotState>,
    done: Condvar,
}

impl ProbeHandle {
    /// The verdict if the probe has finished, without waiting.
    pub fn result(&self) -> Option<Arc<ProbeResult>> {
        match &*self.lock() {
            SlotState::Done(r) => Some(Arc::clone(r)),
            _ => None,
        }
    }

    /// Why the probe could not run (a missing FFmpeg, a spawn failure), once it has finished.
    pub fn error(&self) -> Option<String> {
        match &*self.lock() {
            SlotState::Failed(e) => Some(e.clone()),
            _ => None,
        }
    }

    /// Fingerprint of the FFmpeg this probe ran against.
    pub fn fingerprint(&self) -> &Fingerprint {
        &self.fingerprint
    }

    /// Waits up to `bound` for the verdict; `None` when the probe is still running or failed.
    pub fn wait(&self, bound: Duration) -> Option<Arc<ProbeResult>> {
        let deadline = std::time::Instant::now() + bound;
        let mut state = self.lock();
        loop {
            match &*state {
                SlotState::Done(r) => return Some(Arc::clone(r)),
                SlotState::Failed(_) => return None,
                SlotState::Running => {}
            }
            let now = std::time::Instant::now();
            if now >= deadline {
                return None;
            }
            let (next, _) = self
                .done
                .wait_timeout(state, deadline - now)
                .unwrap_or_else(|e| e.into_inner());
            state = next;
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, SlotState> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn finish(&self, state: SlotState) {
        *self.lock() = state;
        self.done.notify_all();
    }
}

/// The process-wide cache: the last fingerprint probed and its handle.
static CACHE: Mutex<Option<(Fingerprint, Arc<ProbeHandle>)>> = Mutex::new(None);

fn start_with(
    ffmpeg: &Path,
    loader: impl FnOnce(&Path) -> anyhow::Result<ProbeResult> + Send + 'static,
) -> Arc<ProbeHandle> {
    let fingerprint = Fingerprint::of(ffmpeg);
    // The cache lock is held only across the fingerprint check and the thread spawn, never across the
    // probe itself: the probe runs on the spawned thread and never touches `CACHE`, so a slow probe
    // cannot block other callers of `cached_probe` or `probe_async`.
    let mut cache = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((key, handle)) = cache.as_ref() {
        if *key == fingerprint {
            return Arc::clone(handle);
        }
    }
    let handle = Arc::new(ProbeHandle {
        fingerprint: fingerprint.clone(),
        state: Mutex::new(SlotState::Running),
        done: Condvar::new(),
    });
    let path = ffmpeg.to_path_buf();
    let worker = Arc::downgrade(&handle);
    let started = thread::Builder::new()
        .name("ffmpeg-probe".into())
        .spawn(move || {
            // A panic in the loader must not leave the slot `Running` forever: every later start
            // would join this stuck handle and never get a verdict. Record it as failed instead.
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| loader(&path)));
            if let Some(handle) = worker.upgrade() {
                handle.finish(match result {
                    Ok(Ok(r)) => SlotState::Done(Arc::new(r)),
                    Ok(Err(e)) => SlotState::Failed(format!("{e:#}")),
                    Err(_) => SlotState::Failed("the encoder probe panicked".into()),
                });
            }
        });
    if started.is_err() {
        handle.finish(SlotState::Failed(
            "could not start the encoder probe thread".into(),
        ));
    }
    *cache = Some((fingerprint, Arc::clone(&handle)));
    handle
}

/// Starts (or joins) the background probe for this FFmpeg binary and returns its handle.
///
/// Called once at engine start. Repeated calls for the same binary return the same handle and never
/// run a second probe, even if the first is still running.
pub fn probe_async(ffmpeg: &Path) -> Arc<ProbeHandle> {
    start_with(ffmpeg, probe)
}

/// The verdict if one is already available for this binary; never starts a probe and never waits.
///
/// This is what an output's start path uses (E13): a start that names an encoder this FFmpeg build
/// does not have fails at once with the probe's evidence, and every other start pays nothing.
pub fn cached_probe(ffmpeg: &Path) -> Option<Arc<ProbeResult>> {
    let fingerprint = Fingerprint::of(ffmpeg);
    let cache = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    match cache.as_ref() {
        Some((key, handle)) if *key == fingerprint => handle.result(),
        _ => None,
    }
}

/// Starts the probe if needed and waits up to `bound` for the verdict (E13).
///
/// For the settings panel and autotune, not for an output start: a start must never wait for the
/// probe (that is the cost this removes).
pub fn probe_wait(ffmpeg: &Path, bound: Duration) -> Option<Arc<ProbeResult>> {
    probe_async(ffmpeg).wait(bound)
}

#[cfg(test)]
mod cache_tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

    /// The cache is process-wide and single-entry, so these tests must not interleave.
    static SERIAL: Mutex<()> = Mutex::new(());

    fn unique_file(tag: &str, bytes: &[u8]) -> PathBuf {
        static N: AtomicU64 = AtomicU64::new(0);
        let path = std::env::temp_dir().join(format!(
            "ferrous-probe-{tag}-{}-{}.bin",
            std::process::id(),
            N.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::write(&path, bytes).expect("write the fake binary");
        path
    }

    fn canned() -> ProbeResult {
        ProbeResult {
            ffmpeg_version: "N-test".into(),
            working: vec![&ENCODERS[0]],
            failed: Vec::new(),
            audio: AudioSupport::default(),
        }
    }

    /// One probe per binary, however many callers ask: the first start and the second are the same
    /// probe, and the second caller never runs a second process (E13).
    #[test]
    fn the_probe_runs_once_and_every_caller_shares_it() {
        let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let file = unique_file("once", b"fake ffmpeg");
        let runs = Arc::new(AtomicUsize::new(0));
        let count = Arc::clone(&runs);
        // The worker blocks here until this test releases it, so "the start did not wait for the
        // probe" is a fact about the code, not a wall-clock bet on thread startup.
        let gate = Arc::new((Mutex::new(false), Condvar::new()));
        let worker_gate = Arc::clone(&gate);
        let handle = start_with(&file, move |_| {
            count.fetch_add(1, Ordering::Relaxed);
            let (open, cvar) = &*worker_gate;
            let mut open = open.lock().unwrap_or_else(|e| e.into_inner());
            while !*open {
                open = cvar.wait(open).unwrap_or_else(|e| e.into_inner());
            }
            Ok(canned())
        });
        // The probe cannot have finished: its own loader is still blocked. No clock involved.
        assert!(handle.result().is_none(), "no verdict while it runs");
        assert!(!handle.fingerprint().display().is_empty());
        {
            let (open, cvar) = &*gate;
            *open.lock().unwrap_or_else(|e| e.into_inner()) = true;
            cvar.notify_all();
        }
        // A second caller with the same binary joins the same probe.
        let again = probe_async(&file);
        assert!(Arc::ptr_eq(&handle, &again) || again.result().is_some());
        let verdict = handle
            .wait(Duration::from_secs(2))
            .expect("the fake probe finishes");
        assert_eq!(verdict.ffmpeg_version, "N-test");
        assert_eq!(runs.load(Ordering::Relaxed), 1);
        let _ = std::fs::remove_file(&file);
    }

    /// The verdict is cached per binary: a replaced FFmpeg (different size or mtime) is probed again,
    /// and a caller that only reads the cache never starts one (E13).
    #[test]
    fn a_replaced_binary_is_probed_again_and_reads_never_start_one() {
        let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let file = unique_file("cache", b"first binary");
        let runs = Arc::new(AtomicUsize::new(0));
        let count = Arc::clone(&runs);
        let handle = start_with(&file, move |p| {
            count.fetch_add(1, Ordering::Relaxed);
            let mut r = canned();
            r.ffmpeg_version = format!("v{}", std::fs::metadata(p).map_or(0, |m| m.len()));
            Ok(r)
        });
        let first = handle.wait(Duration::from_secs(2)).expect("a verdict");
        assert_eq!(first.ffmpeg_version, "v12");
        // A cached read returns the verdict without starting a probe.
        let before = runs.load(Ordering::Relaxed);
        let cached = cached_probe(&file).expect("the verdict is cached");
        assert_eq!(cached.ffmpeg_version, first.ffmpeg_version);
        assert_eq!(
            runs.load(Ordering::Relaxed),
            before,
            "a read starts nothing"
        );
        // Replace the binary: a different fingerprint, so a new probe.
        thread::sleep(Duration::from_millis(20));
        std::fs::write(&file, b"second, longer binary").expect("rewrite");
        let count = Arc::clone(&runs);
        let second = start_with(&file, move |p| {
            count.fetch_add(1, Ordering::Relaxed);
            let mut r = canned();
            r.ffmpeg_version = format!("v{}", std::fs::metadata(p).map_or(0, |m| m.len()));
            Ok(r)
        });
        let second_verdict = second.wait(Duration::from_secs(2)).expect("a verdict");
        assert_ne!(first.ffmpeg_version, second_verdict.ffmpeg_version);
        assert_eq!(runs.load(Ordering::Relaxed), 2);
        assert_eq!(
            cached_probe(&file).map(|r| r.ffmpeg_version.clone()),
            Some(second_verdict.ffmpeg_version.clone())
        );
        let _ = std::fs::remove_file(&file);
    }

    /// The wait is bounded: a slow probe gives `None` at the bound and the verdict later.
    #[test]
    fn a_waiting_caller_stops_at_its_bound() {
        let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let file = unique_file("bound", b"slow");
        // Same gate as above: the probe is provably unfinished at the bound, so `None` is the
        // bound expiring and not a race with the loader.
        let gate = Arc::new((Mutex::new(false), Condvar::new()));
        let worker_gate = Arc::clone(&gate);
        let handle = start_with(&file, move |_| {
            let (open, cvar) = &*worker_gate;
            let mut open = open.lock().unwrap_or_else(|e| e.into_inner());
            while !*open {
                open = cvar.wait(open).unwrap_or_else(|e| e.into_inner());
            }
            Ok(canned())
        });
        assert!(
            handle.wait(Duration::from_millis(40)).is_none(),
            "the bound must expire, not extend"
        );
        {
            let (open, cvar) = &*gate;
            *open.lock().unwrap_or_else(|e| e.into_inner()) = true;
            cvar.notify_all();
        }
        assert!(handle.wait(Duration::from_secs(2)).is_some());
        let _ = std::fs::remove_file(&file);
    }

    /// "Not in this build" is the only negative the start path acts on; a failed test encode is not.
    #[test]
    fn only_an_encoder_the_build_does_not_list_is_definitive() {
        let mut r = canned();
        let listed = r.working[0];
        assert!(!r.is_absent(listed.name));
        r.failed.push((&ENCODERS[1], "no GPU".into()));
        assert!(
            !r.is_absent(ENCODERS[1].name),
            "a failed test is not absence"
        );
        assert_eq!(r.failed_reason(ENCODERS[1].name), Some("no GPU"));
        assert!(r.is_absent("definitely_not_an_encoder"));
    }

    /// E13 on this machine: what the probe actually costs, cold and warm, and what the start path
    /// pays instead when the verdict is cached. Run with
    /// `cargo test -p ferrous-encode hardware_probe_ffmpeg_probe_cost -- --ignored --nocapture`.
    #[test]
    #[ignore = "runs the real FFmpeg probe (test encodes)"]
    fn hardware_probe_ffmpeg_probe_cost() {
        let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let mut candidates = vec![crate::ffmpeg::locate("")];
        if let Some(p) = std::env::var_os("FERROUS_FFMPEG") {
            candidates.insert(0, PathBuf::from(p));
        }
        let Some(ffmpeg) = candidates.into_iter().find(|p| p.is_file()) else {
            println!("probe: no FFmpeg found (set FERROUS_FFMPEG)");
            return;
        };
        let started = std::time::Instant::now();
        let version = crate::ffmpeg::version(&ffmpeg).expect("ffmpeg -version");
        let version_ms = started.elapsed().as_secs_f64() * 1000.0;

        // Cold: nothing of this process has run FFmpeg's encoder list or its test encodes.
        let started = std::time::Instant::now();
        let first = probe(&ffmpeg).expect("probe");
        let cold_ms = started.elapsed().as_secs_f64() * 1000.0;
        // Warm: the same work again (the OS file cache is hot, the GPU state is warm).
        let started = std::time::Instant::now();
        let second = probe(&ffmpeg).expect("probe");
        let warm_ms = started.elapsed().as_secs_f64() * 1000.0;
        assert_eq!(
            first.working.iter().map(|e| e.name).collect::<Vec<_>>(),
            second.working.iter().map(|e| e.name).collect::<Vec<_>>(),
            "the verdict must be stable"
        );

        // The start path: start the background probe, then time the cached reads (one while it is
        // running, one after) — a stat plus a mutex, never a process.
        let _ = probe_async(&ffmpeg);
        let started = std::time::Instant::now();
        let during = cached_probe(&ffmpeg);
        let during_us = started.elapsed().as_secs_f64() * 1e6;
        let _ = probe_wait(&ffmpeg, PROBE_WAIT);
        let started = std::time::Instant::now();
        let after = cached_probe(&ffmpeg);
        let after_us = started.elapsed().as_secs_f64() * 1e6;
        assert!(after.is_some(), "the background probe finishes");

        println!(
            "probe: ffmpeg -version {version_ms:.1} ms ({version}); encode probe {cold_ms:.0} ms \
             cold, {warm_ms:.0} ms warm, {} working / {} failed; start path cached read \
             {during_us:.0} us while running (verdict {}) and {after_us:.0} us after",
            first.working.len(),
            first.failed.len(),
            if during.is_some() { "ready" } else { "not yet" }
        );
    }
}
