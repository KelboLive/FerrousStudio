//! An OBS outside 30-32 is a deterministic failure, so M1 must not spend its restart budget on it.
//!
//! The host refuses the version before libobs starts (`tools/obs-host/src/main.rs`), and nothing about
//! the machine changes between two attempts half a second apart: one start, one event, and the source
//! waits for a manual retry (which gets a full budget, because the user may have installed a supported
//! OBS). Every other failure keeps the M1 path.
//!
//! Real libobs is not needed: this test binary doubles as `ferrous-obs-host` (the pattern
//! `crates/ferrous-obs/tests/host_requests.rs` uses), spawned with `FERROUS_TEST_OBS_HOST=1`. The mode
//! is `unsupported` (refuse the version, the real host's wording) or `crash` (answer, then die a
//! moment later). Each start appends its pid to a log, so "how many host processes were started" is
//! measured, not inferred.
//!
//! Run with `cargo test -p ferrous-capture --test obs_permanent -- --nocapture`.

use std::io::{BufRead, Write};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use ferrous_capture::obs::ObsPluginSource;
use ferrous_capture::{NoticeSink, Source, SourceNotice};
use ferrous_obs::protocol::{Command_, Reply};

/// Set for the child process: it is the stand-in host, not the test.
const FAKE_ENV: &str = "FERROUS_TEST_OBS_HOST";
/// Which case the stand-in plays.
const MODE_ENV: &str = "FERROUS_TEST_HOST_MODE";
/// Where the stand-in records each start (one pid per line).
const SPAWN_LOG_ENV: &str = "FERROUS_TEST_SPAWN_LOG";

/// The host's own refusal (`tools/obs-host/src/main.rs`); `Host::spawn` prefixes "OBS plugin host: ".
const UNSUPPORTED: &str = "libobs 33.0.0 isn't supported (OBS 30 to 32 are)";
/// Restarts allowed in a row before the source gives up (`obs.rs`'s `MAX_ATTEMPTS`).
const MAX_ATTEMPTS: usize = 5;
/// The whole 0.5+1+2+4+8 s budget.
const BUDGET: Duration = Duration::from_secs(15);

type Check = fn(&Env) -> Result<(), String>;

fn main() {
    // `cargo nextest` enumerates a test binary by running it with `--list` and parsing lines of the
    // form "<name>: test". This binary has its own runner (`harness = false`), so without this arm it
    // printed its banner instead and nextest failed to build the *whole* test list, so CI ran no
    // tests at all ("line ... did not end with the string \": test\"").
    //
    // nextest does not execute custom-harness binaries even when they list a name, so this one is
    // skipped there; the checks below still run under `cargo test -p ferrous-capture --test
    // obs_permanent`, which is how they are exercised locally. See ROADMAP-NEXT.md for the follow-up
    // to make them a normal harness so CI runs them again.
    if std::env::args().any(|a| a == "--list") {
        println!("obs_permanent: test");
        return;
    }
    if std::env::var_os(FAKE_ENV).is_some() {
        fake_host();
    }
    let env = Env::new();
    let checks: &[(&str, Check)] = &[
        (
            "an unsupported OBS is one start and one event",
            unsupported_is_one_start,
        ),
        (
            "retry after it starts the host once more",
            retry_starts_once_more,
        ),
        (
            "a crash still spends the five-attempt budget",
            crash_spends_the_budget,
        ),
    ];
    let mut failures = 0usize;
    println!("ferrous-capture: OBS permanent start failure");
    for (name, check) in checks {
        let t = Instant::now();
        match check(&env) {
            Ok(()) => println!("  PASS  {name:<45} {:>6.1} s", t.elapsed().as_secs_f32()),
            Err(e) => {
                failures += 1;
                println!("  FAIL  {name:<45} {e}");
            }
        }
    }
    let _ = std::fs::remove_dir_all(&env.dir);
    if failures > 0 {
        eprintln!("{failures} check(s) failed");
        std::process::exit(1);
    }
    println!("all checks passed");
}

// ---------------------------------------------------------------------------------------------------
// The stand-in host (this binary, spawned as ferrous-obs-host)
// ---------------------------------------------------------------------------------------------------

fn fake_host() -> ! {
    // Count the process before anything can fail: the checks assert on the number of starts.
    if let Some(path) = std::env::var_os(SPAWN_LOG_ENV) {
        if let Ok(mut f) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(PathBuf::from(path))
        {
            let _ = writeln!(f, "{}", std::process::id());
        }
    }
    let mode = std::env::var(MODE_ENV).unwrap_or_default();
    let mut out = std::io::stdout().lock();
    if mode == "unsupported" {
        // The real host answers its handshake with this error and stops, before libobs loads.
        let _ = writeln!(
            out,
            "{}",
            serde_json::to_string(&Reply::Error {
                message: UNSUPPORTED.into()
            })
            .unwrap()
        );
        let _ = out.flush();
        std::process::exit(2);
    }
    let ready = Reply::Ready {
        version: "30.0.0-test".into(),
    };
    let _ = writeln!(out, "{}", serde_json::to_string(&ready).unwrap());
    let _ = out.flush();
    for line in std::io::stdin().lock().lines() {
        let Ok(line) = line else { break };
        let Ok(cmd) = serde_json::from_str::<Command_>(&line) else {
            continue;
        };
        let (reply, die_after) = match cmd {
            Command_::Create { epoch, .. } => (
                Reply::Created {
                    width: 2,
                    height: 2,
                    source_id: epoch,
                },
                // `crash`: a plugin takes the host down a moment after the source exists, which is the
                // ordinary M1 crash (the source was published, then the process went away).
                mode == "crash",
            ),
            Command_::Properties => (
                Reply::Properties {
                    properties: Vec::new(),
                    settings: serde_json::json!({}),
                },
                false,
            ),
            Command_::Update { .. } | Command_::Click { .. } => (Reply::Ok, false),
            Command_::List => (
                Reply::Types {
                    inputs: Vec::new(),
                    filters: Vec::new(),
                },
                false,
            ),
            Command_::Quit => break,
        };
        if writeln!(out, "{}", serde_json::to_string(&reply).unwrap()).is_err() {
            break;
        }
        let _ = out.flush();
        if die_after {
            // Long enough that the start is definitely published (the worker would otherwise report
            // "stopped while being created" and the attempt count would differ by one).
            std::thread::sleep(Duration::from_millis(300));
            std::process::exit(7);
        }
    }
    std::process::exit(0);
}

// ---------------------------------------------------------------------------------------------------
// Harness
// ---------------------------------------------------------------------------------------------------

struct Env {
    dir: PathBuf,
    spawns: PathBuf,
}

impl Env {
    fn new() -> Self {
        let dir =
            std::env::temp_dir().join(format!("ferrous-obs-permanent-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("temp dir");
        let exe = std::env::current_exe().expect("the test binary");
        // The source spawns this binary as its host; `obs_dir` only has to exist.
        std::env::set_var("FERROUS_OBS_HOST", &exe);
        std::env::set_var(FAKE_ENV, "1");
        std::env::set_var("FERROUS_OBS_DIR", &dir);
        let spawns = dir.join("spawns.log");
        std::env::set_var(SPAWN_LOG_ENV, &spawns);
        Self { dir, spawns }
    }

    /// The hosts started so far (one pid per line).
    fn starts(&self) -> usize {
        std::fs::read_to_string(&self.spawns)
            .map(|s| s.lines().filter(|l| !l.trim().is_empty()).count())
            .unwrap_or(0)
    }

    fn mode(&self, mode: &str) {
        std::env::set_var(MODE_ENV, mode);
    }
}

/// Notice channel and a source told to use `mode`. The source's own status and the notices are what a
/// user sees, so the checks read those.
struct Running {
    source: ObsPluginSource,
    notices: Arc<Mutex<Vec<SourceNotice>>>,
}

fn start(env: &Env, mode: &str) -> Result<Running, String> {
    env.mode(mode);
    let notices = Arc::new(Mutex::new(Vec::new()));
    let sink: NoticeSink = {
        let n = notices.clone();
        Arc::new(move |ev| n.lock().unwrap().push(ev))
    };
    let source = ObsPluginSource::start("test.input", "{}", None, 0, Some(sink))
        .map_err(|e| format!("start: {e:#}"))?;
    Ok(Running { source, notices })
}

/// Polls the source's status until it contains `needle`.
fn wait_for_status(
    run: &mut Running,
    needle: &str,
    timeout: Duration,
) -> Result<(String, Duration), String> {
    let t = Instant::now();
    loop {
        if let Some(s) = run.source.status() {
            if s.contains(needle) {
                return Ok((s, t.elapsed()));
            }
        }
        if t.elapsed() >= timeout {
            return Err(format!(
                "status never said {needle:?} within {timeout:?}; now {:?}",
                run.source.status()
            ));
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn notices_of(run: &Running) -> Vec<SourceNotice> {
    run.notices.lock().unwrap().clone()
}

// ---------------------------------------------------------------------------------------------------
// Checks
// ---------------------------------------------------------------------------------------------------

/// The host's refusal costs one process and one event; the text is the host's own.
fn unsupported_is_one_start(env: &Env) -> Result<(), String> {
    let base = env.starts();
    let mut run = start(env, "unsupported")?;
    let (status, took) = wait_for_status(&mut run, "isn't supported", Duration::from_secs(10))?;
    if took >= Duration::from_secs(5) {
        return Err(format!("the refusal took {took:?}: M1 walked the backoff"));
    }
    if !status.contains("OBS 30 to 32 are") {
        return Err(format!("the host's text was not kept: {status}"));
    }
    // Longer than the first backoff (0.5 s) and the second (1 s): a second start would be visible.
    std::thread::sleep(Duration::from_millis(2_500));
    let started = env.starts() - base;
    if started != 1 {
        return Err(format!(
            "{started} host starts for a permanent failure: expected 1 (status: {status})"
        ));
    }
    let events = notices_of(&run);
    let [event] = events.as_slice() else {
        return Err(format!("{} events, expected 1: {events:?}", events.len()));
    };
    match event {
        SourceNotice::Error(text) if text.contains("isn't supported") => Ok(()),
        other => Err(format!("the event lost the host's text: {other:?}")),
    }
}

/// A support install means the user presses Retry: it must start the host again, once per request.
fn retry_starts_once_more(env: &Env) -> Result<(), String> {
    let base = env.starts();
    let mut run = start(env, "unsupported")?;
    wait_for_status(&mut run, "isn't supported", Duration::from_secs(10))?;
    if !run.source.retry() {
        return Err("the source refused the retry".into());
    }
    // The retried host starts (a full budget, not a silent no-op) and fails the same way, once.
    let deadline = Instant::now() + Duration::from_secs(10);
    while env.starts() - base < 2 {
        if Instant::now() >= deadline {
            return Err("retry did not start the host again".into());
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    wait_for_status(&mut run, "isn't supported", Duration::from_secs(10))?;
    // Nothing more follows: the permanent failure does not loop after a retry either.
    std::thread::sleep(Duration::from_millis(2_500));
    let started = env.starts() - base;
    if started != 2 {
        return Err(format!(
            "{started} host starts: expected one for the failure and one for the retry"
        ));
    }
    Ok(())
}

/// Every other failure keeps the M1 path: the first host is published, then five restarts at
/// 0.5/1/2/4/8 s before it gives up.
fn crash_spends_the_budget(env: &Env) -> Result<(), String> {
    let base = env.starts();
    let mut run = start(env, "crash")?;
    let (status, took) = wait_for_status(&mut run, "failed 5 times", Duration::from_secs(45))?;
    if took < BUDGET {
        return Err(format!(
            "gave up after {took:?}: the 0.5/1/2/4/8 s backoff was not honoured"
        ));
    }
    let started = env.starts() - base;
    if started != MAX_ATTEMPTS + 1 {
        return Err(format!(
            "{started} host starts: expected the first host plus {MAX_ATTEMPTS} restarts ({status})"
        ));
    }
    // The source is failed, not stopped: it still reports a status and still takes a retry.
    if run.source.status().is_none() {
        return Err("a failed source went quiet".into());
    }
    Ok(())
}
