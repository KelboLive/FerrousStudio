//! M1 acceptance (`docs/PLUGIN-ISOLATION.md`): killing the OBS plugin host during stream+record.
//!
//! Real libobs is not needed: the test binary doubles as a stand-in `ferrous-obs-host` (it speaks the
//! same JSON-line protocol and streams BGRA over the loopback socket), so the kill, the restart and the
//! frame path are the production ones. The stand-in is spawned as `FERROUS_OBS_HOST` with
//! `FERROUS_FAKE_OBS_HOST=1`; its picture carries a per-start *generation* so the test can tell a held
//! frame (old generation) from a picture produced by the replacement host (new generation), and from
//! the offline slate.
//!
//! Measured, 3 rounds of killing the host mid-stream:
//! - the canvas never loses its picture (no missing previews at 10 ms sampling, and never the slate:
//!   the held frame is shown until the new host's frames arrive);
//! - a replacement host is running within 5 s and its frames reach the canvas;
//! - record and stream keep advancing across the restart, and the recording's duration tracks the wall
//!   clock (CFR, no gap);
//! - the crash and restart events are drained;
//! - after five failed starts the source gives up (measured spawn count and elapsed time match the
//!   0.5/1/2/4/8 s budget), the slate shows, and `retry_source` recovers it;
//! - a Created reply for another epoch is rejected, and a host that dies right after answering is
//!   retried instead of being kept;
//! - no host processes are left behind.
//!
//! Run with `cargo test -p ferrous-engine --test obs_recovery_e2e -- --nocapture` (skips when FFmpeg is
//! not installed).

use std::collections::HashMap;
use std::io::{BufRead, Write};
use std::net::{TcpStream, UdpSocket};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use ferrous_capture::Source;
use ferrous_core::{
    EncoderSettings, RecordSettings, RendererMode, SceneCollection, Settings, SourceConfig,
    VideoSettings,
};
use ferrous_engine::{Engine, EngineEvent};
use ferrous_obs::protocol::{Command_, MediaHeader, Reply, KIND_VIDEO};
use ferrous_obs::ObsSource;

/// A check: named, and either passes or says what went wrong.
type Check = fn(&Env) -> Result<(), String>;

const W: u32 = 320;
const H: u32 = 240;
const FPS: u32 = 30;
const TYPE_ID: &str = "ferrous_fake_source";
const MAX_ATTEMPTS: u32 = 5;
/// The offline slate's green byte, so a sample can tell it from a host's picture.
const SLATE_G: u8 = 0x1c;

fn main() {
    // `cargo nextest` enumerates a test binary with `--list` and parses "<name>: test" lines. This
    // binary has its own runner (`harness = false`) and doubles as the fake host, so answer the list
    // protocol or nextest fails to build the whole test list and CI runs nothing. nextest skips
    // custom-harness binaries after listing; the checks still run under `cargo test -p ferrous-engine
    // --test obs_recovery_e2e`. See ROADMAP-NEXT.md.
    if std::env::args().any(|a| a == "--list") {
        println!("obs_recovery_e2e: test");
        return;
    }
    if std::env::var_os("FERROUS_FAKE_OBS_HOST").is_some() {
        fake_host();
    }
    let env = Env::new();
    let mut failures = 0usize;
    let only = std::env::var("FERROUS_M1_CHECK").unwrap_or_default();
    println!("M1 acceptance: OBS plugin host crash recovery (stand-in host)");
    let checks: &[(&str, Check)] = &[
        ("late reply from a dead host", late_reply),
        ("crash recovery x3", crash_recovery_x3),
        ("bounded attempts and retry", bounded_attempts_and_retry),
        ("no orphan hosts", no_orphan_hosts),
    ];
    for (name, check) in checks {
        if !only.is_empty() && !name.contains(&only) {
            continue;
        }
        let t = Instant::now();
        match check(&env) {
            Ok(()) => println!("  PASS  {name:<30} {:>6.1} s", t.elapsed().as_secs_f32()),
            Err(e) => {
                failures += 1;
                println!("  FAIL  {name:<30} {e}");
            }
        }
    }
    let _ = std::fs::remove_dir_all(&env.dir);
    if failures > 0 {
        eprintln!("{failures} M1 check(s) failed");
        std::process::exit(1);
    }
    println!("M1 acceptance: all checks passed");
}

// ---------------------------------------------------------------------------------------------------
// The stand-in host (this binary, spawned as ferrous-obs-host)
// ---------------------------------------------------------------------------------------------------

/// Paints every pixel as BGRA `[0x20, generation, frame_counter, 0xff]`: the preview shows it as RGBA
/// `[counter, generation, 0x20, 0xff]`, which is stable through the CPU compositor.
fn stream_video(port: u16, generation: u8) {
    let mut sock = loop {
        match TcpStream::connect(("127.0.0.1", port)) {
            Ok(s) => break s,
            Err(_) => std::thread::sleep(Duration::from_millis(10)),
        }
    };
    let _ = sock.set_nodelay(true);
    let mut buf = vec![0u8; (W * H * 4) as usize];
    let mut counter: u32 = 0;
    loop {
        for px in buf.as_chunks_mut::<4>().0.iter_mut() {
            *px = [0x20, generation, counter as u8, 0xff];
        }
        let header = MediaHeader {
            kind: KIND_VIDEO,
            width: W,
            height: H,
            timestamp: u64::from(counter),
            len: buf.len() as u32,
        };
        if sock.write_all(&header.to_bytes()).is_err() || sock.write_all(&buf).is_err() {
            return;
        }
        counter = counter.wrapping_add(1);
        std::thread::sleep(Duration::from_millis(1000 / u64::from(FPS)));
    }
}

/// Appends this process to the spawn log and returns its generation (1-based), which the video carries.
fn record_spawn(pid: u32) -> u8 {
    let Some(path) = std::env::var_os("FERROUS_FAKE_SPAWN_LOG") else {
        return 1;
    };
    let path = PathBuf::from(path);
    let generation = std::fs::read_to_string(&path)
        .map(|s| s.lines().count() as u8 + 1)
        .unwrap_or(1);
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
    {
        let _ = writeln!(f, "{pid}");
    }
    generation
}

fn created_reply(source_id: u64) -> Reply {
    Reply::Created {
        width: W,
        height: H,
        source_id,
    }
}

fn fake_host() -> ! {
    let args: Vec<String> = std::env::args().collect();
    let arg = |k: &str| {
        args.iter()
            .position(|a| a == k)
            .and_then(|i| args.get(i + 1))
            .cloned()
    };
    let port: u16 = arg("--media-port")
        .and_then(|p| p.parse().ok())
        .expect("--media-port");
    let pid = std::process::id();
    let generation = record_spawn(pid);
    std::thread::spawn(move || stream_video(port, generation));

    // A crash is an abrupt process exit (no clean shutdown), like a plugin taking the host with it.
    // The file names this pid, or says "all" so every restart of a phase dies too.
    if let Some(path) = std::env::var_os("FERROUS_FAKE_CRASH").map(PathBuf::from) {
        std::thread::spawn(move || loop {
            std::thread::sleep(Duration::from_millis(25));
            if let Ok(s) = std::fs::read_to_string(&path) {
                let s = s.trim();
                if s == "all" || s == pid.to_string() {
                    std::process::exit(7);
                }
            }
        });
    }

    let mut out = std::io::stdout();
    let _ = writeln!(
        out,
        "{}",
        serde_json::to_string(&Reply::Ready {
            version: "stand-in-1".into()
        })
        .unwrap()
    );
    let _ = out.flush();
    let die_after_create = std::env::var_os("FERROUS_FAKE_DIE_AFTER_CREATE").is_some();
    let bad_epoch = std::env::var_os("FERROUS_FAKE_BAD_EPOCH").is_some();
    for line in std::io::stdin().lock().lines() {
        let Ok(line) = line else { break };
        let Ok(cmd) = serde_json::from_str::<Command_>(&line) else {
            continue;
        };
        let reply = match cmd {
            Command_::Create { epoch, .. } => {
                if die_after_create {
                    // Answer first, then die: the reply comes from a host that is already going away.
                    let _ = writeln!(
                        out,
                        "{}",
                        serde_json::to_string(&created_reply(epoch)).unwrap()
                    );
                    let _ = out.flush();
                    std::process::exit(7);
                }
                created_reply(if bad_epoch { epoch + 1000 } else { epoch })
            }
            Command_::Update { .. } | Command_::Click { .. } => Reply::Ok,
            Command_::Properties => Reply::Properties {
                properties: Vec::new(),
                settings: serde_json::json!({}),
            },
            Command_::List => Reply::Types {
                inputs: Vec::new(),
                filters: Vec::new(),
            },
            Command_::Quit => break,
        };
        let _ = writeln!(out, "{}", serde_json::to_string(&reply).unwrap());
        let _ = out.flush();
    }
    std::process::exit(0);
}

// ---------------------------------------------------------------------------------------------------
// Harness
// ---------------------------------------------------------------------------------------------------

struct Env {
    dir: PathBuf,
    crash: PathBuf,
    spawns: PathBuf,
}

impl Env {
    fn new() -> Self {
        let dir = std::env::temp_dir().join(format!("ferrous-m1-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("temp dir");
        let exe = std::env::current_exe().expect("the test binary");
        // The engine spawns this binary as its OBS host.
        std::env::set_var("FERROUS_OBS_HOST", &exe);
        std::env::set_var("FERROUS_FAKE_OBS_HOST", "1");
        std::env::set_var("FERROUS_OBS_DIR", &dir);
        let crash = dir.join("crash.txt");
        let spawns = dir.join("spawns.log");
        std::env::set_var("FERROUS_FAKE_CRASH", &crash);
        std::env::set_var("FERROUS_FAKE_SPAWN_LOG", &spawns);
        Self { dir, crash, spawns }
    }

    fn spawns(&self) -> Vec<u32> {
        std::fs::read_to_string(&self.spawns)
            .map(|s| s.lines().filter_map(|l| l.trim().parse().ok()).collect())
            .unwrap_or_default()
    }

    /// Stops a phase: no crash armed, and every host that is still running has exited.
    fn quiet(&self) {
        let _ = std::fs::remove_file(&self.crash);
        let _ = wait_until("hosts to exit", Duration::from_secs(10), || {
            self.spawns()
                .into_iter()
                .all(|p| !process_alive(p))
                .then_some(())
        });
    }
}

fn have_ffmpeg() -> bool {
    // Probed once per process. Every test in an e2e binary calls this, so a full-parallel run
    // spawned ~74 `ffmpeg -version` processes at the same moment - a load spike exactly when the
    // first tests start, and a false red waiting to happen (`HUNT-TESTS` 2, environment flakes).
    static AVAILABLE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *AVAILABLE.get_or_init(have_ffmpeg_uncached)
}

fn have_ffmpeg_uncached() -> bool {
    let available = Command::new("ffmpeg").arg("-version").output().is_ok()
        && Command::new("ffprobe").arg("-version").output().is_ok();
    if available {
        // The app prewarms the `-thread_queue_size` probe at engine start; these tests start
        // outputs through the engine without that startup, so on a build that refuses the option
        // in front of an input (the pinned CI FFmpeg) every output fails at input open.
        ferrous_output::prewarm_ffmpeg(Path::new("ffmpeg"));
    }
    available
}

/// Polls `f` until it answers; `Err` after `timeout`.
fn wait_until<T>(
    what: &str,
    timeout: Duration,
    mut f: impl FnMut() -> Option<T>,
) -> Result<T, String> {
    let t = Instant::now();
    loop {
        if let Some(v) = f() {
            return Ok(v);
        }
        if t.elapsed() >= timeout {
            return Err(format!("timed out after {timeout:?} waiting for {what}"));
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[cfg(windows)]
fn process_alive(pid: u32) -> bool {
    let Ok(out) = Command::new("tasklist")
        .args(["/FI", &format!("PID eq {pid}"), "/NH"])
        .output()
    else {
        return false;
    };
    String::from_utf8_lossy(&out.stdout).contains(&pid.to_string())
}

#[cfg(not(windows))]
fn process_alive(pid: u32) -> bool {
    Command::new("kill")
        .args(["-0", &pid.to_string()])
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

/// The preview's top-left and centre pixels (RGBA): enough to tell a host's picture (its generation
/// sits in the top-left pixel) from the offline slate (dark centre, lighter border).
fn sample(engine: &Engine) -> Option<([u8; 4], [u8; 4])> {
    let p = engine.preview()?;
    let (w, h) = (p.width as usize, p.height as usize);
    let at = |x: usize, y: usize| {
        let i = (y * w + x) * 4;
        [p.rgba[i], p.rgba[i + 1], p.rgba[i + 2], p.rgba[i + 3]]
    };
    Some((at(0, 0), at(w / 2, h / 2)))
}

/// The preview's first pixel as RGBA.
fn pixel(engine: &Engine) -> Option<[u8; 4]> {
    sample(engine).map(|(corner, _)| corner)
}

fn is_slate(center: [u8; 4]) -> bool {
    center[0] == SLATE_G && center[1] == SLATE_G && center[2] == SLATE_G
}

/// The stand-in generation painted into the current picture.
fn generation_of(engine: &Engine) -> Option<u8> {
    pixel(engine).map(|p| p[1])
}

/// The generation of the host that is *currently* running (the last line in the spawn log), when the
/// canvas actually shows that host's picture. A blank canvas or the scene background can share the
/// green byte by chance, so the log is the authority.
fn shown_generation(engine: &Engine, env: &Env) -> Option<u8> {
    let generation = env.spawns().len() as u8;
    generation_of(engine).filter(|g| *g == generation && *g > 0)
}

fn registry_pid(id: u64) -> Option<u32> {
    ferrous_obs::registry()
        .lock()
        .get(&id)
        .and_then(|w| w.upgrade())
        .map(|h| h.pid())
}

fn start_engine(dir: &Path) -> Result<(Engine, u64), String> {
    let mut settings = Settings {
        video: VideoSettings {
            base_width: W,
            base_height: H,
            output_width: W,
            output_height: H,
            fps: FPS,
            renderer: RendererMode::Cpu,
            vertical: None,
            conversion: Default::default(),
            gpu_priority: false,
            zero_copy_encoding: false,
            gpu_preview: false,
            gpu_link_frames: false,
        },
        record: RecordSettings {
            folder: dir.join("rec"),
            encoder: EncoderSettings {
                encoder: "libx264".into(),
                preset: "ultrafast".into(),
                ..Default::default()
            },
            filename_format: "m1".into(),
            ..Default::default()
        },
        ..Default::default()
    };
    settings.audio.desktop_enabled = false;
    settings.audio.mic_enabled = false;
    settings.record = RecordSettings {
        folder: dir.join("rec"),
        encoder: EncoderSettings {
            encoder: "libx264".into(),
            preset: "ultrafast".into(),
            ..Default::default()
        },
        filename_format: "m1".into(),
        ..Default::default()
    };
    let mut scenes = SceneCollection::default();
    scenes.current_scene_mut().items.clear();
    let id = scenes.add_item(
        "OBS plugin",
        SourceConfig::ObsPlugin {
            type_id: TYPE_ID.into(),
            name: "Stand-in".into(),
            settings: "{}".into(),
        },
    );
    Ok((Engine::start(settings, scenes), id))
}

fn probe_duration(path: &Path) -> Option<f32> {
    let out = Command::new("ffprobe")
        .args([
            "-v",
            "error",
            "-show_entries",
            "format=duration",
            "-of",
            "default=nw=1:nk=1",
        ])
        .arg(path)
        .output()
        .ok()?;
    String::from_utf8_lossy(&out.stdout).trim().parse().ok()
}

fn newest_recording(dir: &Path) -> Option<PathBuf> {
    let mut files: Vec<PathBuf> = std::fs::read_dir(dir)
        .ok()?
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|e| e == "mkv"))
        .collect();
    files.sort();
    files.pop()
}

// ---------------------------------------------------------------------------------------------------
// Checks
// ---------------------------------------------------------------------------------------------------

/// A reply that doesn't belong to this start must not count as one: a Created for another epoch is
/// rejected, and a host that answers and goes away is retried rather than kept.
fn late_reply(env: &Env) -> Result<(), String> {
    env.quiet();
    std::env::set_var("FERROUS_FAKE_BAD_EPOCH", "1");
    let foreign = ObsSource::start(TYPE_ID, "{}", None);
    std::env::remove_var("FERROUS_FAKE_BAD_EPOCH");
    match foreign {
        Err(e) if format!("{e:#}").contains("late reply") => {
            println!("        foreign epoch's Created reply rejected: {e:#}")
        }
        Ok(_) => return Err("a Created reply for another epoch was accepted".into()),
        Err(e) => return Err(format!("unexpected error for a foreign epoch: {e:#}")),
    }

    std::env::set_var("FERROUS_FAKE_DIE_AFTER_CREATE", "1");
    let spawned_before = env.spawns().len();
    let source = ferrous_capture::obs::ObsPluginSource::start(TYPE_ID, "{}", None, 0, None);
    let source = source.map_err(|e| format!("{e:#}"))?;
    // A host that answers and exits is not a running source: the supervisor must keep trying.
    let retried = wait_until(
        "a retry after a host that died on creation",
        Duration::from_secs(12),
        || (env.spawns().len() >= spawned_before + 2).then_some(()),
    );
    // Leave the doomed hosts behind; the in-flight attempt (or the next one) must now come up.
    std::env::remove_var("FERROUS_FAKE_DIE_AFTER_CREATE");
    if let Err(e) = &retried {
        return Err(format!(
            "{e}; spawns {:?} (before {spawned_before}), status {:?}, host {:?}",
            env.spawns(),
            source.status(),
            source.host().map(|h| (h.pid(), h.is_alive()))
        ));
    }
    let live = wait_until(
        "a live host after the doomed ones",
        Duration::from_secs(15),
        || source.host().filter(|h| h.is_alive()).map(|h| h.pid()),
    )?;
    println!(
        "        a host that died on creation was retried ({} spawns) until {live} came up",
        env.spawns().len() - spawned_before
    );
    drop(source);
    env.quiet();
    Ok(())
}

/// The M1 acceptance run: kill the host during stream+record, three times.
fn crash_recovery_x3(env: &Env) -> Result<(), String> {
    if !have_ffmpeg() {
        return Err("FFmpeg/ffprobe not installed: the stream+record half of M1 can't run".into());
    }
    env.quiet();
    let (engine, id) = start_engine(&env.dir)?;
    let first = wait_until(
        "the stand-in host's first picture",
        Duration::from_secs(20),
        || shown_generation(&engine, env).filter(|_| registry_pid(id).is_some()),
    );
    if let Err(e) = first {
        return Err(format!(
            "{e}; spawns {:?}, source_info {:?}",
            env.spawns(),
            engine.source_info(id)
        ));
    }
    let info = wait_until("the source's size", Duration::from_secs(5), || {
        engine
            .source_info(id)
            .filter(|((w, h), _)| (*w, *h) == (W, H))
    })?;
    if info.1.is_some() {
        return Err(format!(
            "source_info reports an error before any crash: {info:?}"
        ));
    }

    let rec_started = Instant::now();
    engine
        .start_recording()
        .map_err(|e| format!("record: {e:#}"))?;
    let udp = UdpSocket::bind("127.0.0.1:0").map_err(|e| e.to_string())?;
    let url = format!("udp://{}", udp.local_addr().map_err(|e| e.to_string())?);
    engine
        .start_streaming_as(&HashMap::new(), Some((url.clone(), String::new())))
        .map_err(|e| format!("stream to {url}: {e:#}"))?;
    wait_until("recording frames", Duration::from_secs(15), || {
        (engine.status().recording.frames_written > 0).then_some(())
    })?;
    wait_until("stream frames", Duration::from_secs(15), || {
        (engine.status().streaming.active && engine.status().streaming.frames_written > 0)
            .then_some(())
    })?;
    println!(
        "        stream {url}; record {}",
        env.dir.join("rec").display()
    );

    let mut restarts = Vec::new();
    for round in 1..=3u8 {
        let pid = registry_pid(id).ok_or("the host isn't in the registry")?;
        let generation = shown_generation(&engine, env).ok_or("no live picture before the kill")?;
        let recorded = engine.status().recording.frames_written;
        let streamed = engine.status().streaming.frames_written;
        // Arm the crash for this host only, so its replacement survives.
        std::fs::write(&env.crash, pid.to_string()).map_err(|e| e.to_string())?;

        let t0 = Instant::now();
        let mut missing = 0usize;
        let mut slate = 0usize;
        let mut samples = 0usize;
        let mut new_pid = None;
        while t0.elapsed() < Duration::from_secs(5) {
            samples += 1;
            match sample(&engine) {
                None => missing += 1,
                Some((_, center)) if is_slate(center) => slate += 1,
                Some(_) => {}
            }
            if let Some(p) = registry_pid(id) {
                if p != pid {
                    new_pid = Some(p);
                    break;
                }
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let took = t0.elapsed();
        let new_pid =
            new_pid.ok_or_else(|| format!("round {round}: no replacement host in 5 s"))?;
        if missing > 0 {
            return Err(format!(
                "round {round}: the picture was missing for {missing} of {samples} samples while restarting"
            ));
        }
        if slate > 0 {
            return Err(format!(
                "round {round}: the offline slate showed ({slate} samples): the held picture was lost before 5 s"
            ));
        }
        // The replacement host's own frames reach the canvas, so the picture is live again.
        wait_until(
            "the replacement host's picture",
            Duration::from_secs(3),
            || shown_generation(&engine, env).filter(|g| *g > generation),
        )?;
        // Record and stream kept advancing across the restart: the held picture is still a frame.
        let after_record = engine.status().recording.frames_written;
        let after_stream = engine.status().streaming.frames_written;
        if after_record <= recorded {
            return Err(format!(
                "round {round}: recording stopped advancing ({recorded} -> {after_record})"
            ));
        }
        if after_stream <= streamed {
            return Err(format!(
                "round {round}: streaming stopped advancing ({streamed} -> {after_stream})"
            ));
        }
        let mut crash_event = false;
        let mut restart_event = false;
        wait_until(
            "the crash and restart events",
            Duration::from_secs(3),
            || {
                for e in engine.drain_events() {
                    match e {
                        EngineEvent::Error(m)
                            if m.contains("OBS plugin") && m.contains("restarting") =>
                        {
                            crash_event = true
                        }
                        EngineEvent::Info(m)
                            if m.contains("OBS plugin") && m.contains("restarted") =>
                        {
                            restart_event = true
                        }
                        _ => {}
                    }
                }
                (crash_event && restart_event).then_some(())
            },
        )?;
        println!(
            "        round {round}: pid {pid} -> {new_pid} in {:.2} s; {samples} preview samples (0 missing, 0 slate); record {recorded}->{after_record}, stream {streamed}->{after_stream}; crash+restart events drained",
            took.as_secs_f32()
        );
        restarts.push(took);
    }

    // Steady state after the recoveries, for the record (record/stream fps from the counters).
    let (r0, s0) = (
        engine.status().recording.frames_written,
        engine.status().streaming.frames_written,
    );
    let steady = Instant::now();
    std::thread::sleep(Duration::from_secs(2));
    let st = engine.status();
    let secs = steady.elapsed().as_secs_f32();
    let record_fps = (st.recording.frames_written - r0) as f32 / secs;
    let stream_fps = (st.streaming.frames_written - s0) as f32 / secs;
    if record_fps < FPS as f32 * 0.6 || stream_fps < FPS as f32 * 0.6 {
        return Err(format!(
            "after the recoveries: record {record_fps:.1} fps, stream {stream_fps:.1} fps (expected ~{FPS})"
        ));
    }

    // The recording has no gap: its duration tracks the wall clock of the run.
    let wall = rec_started.elapsed().as_secs_f32();
    engine.stop_recording();
    wait_until("the recording to finalise", Duration::from_secs(30), || {
        engine
            .drain_events()
            .into_iter()
            .any(|e| matches!(e, EngineEvent::Info(m) if m.contains("Recording saved")))
            .then_some(())
    })?;
    engine.stop_streaming();
    let path = newest_recording(&env.dir.join("rec")).ok_or("no recording was written")?;
    let duration = probe_duration(&path).ok_or("ffprobe couldn't read the recording")?;
    if duration < wall * 0.8 {
        return Err(format!(
            "the recording is {duration:.2} s for a {wall:.2} s run: frames were lost"
        ));
    }
    let worst = restarts.iter().copied().max().unwrap_or_default();
    println!(
        "        steady: record {record_fps:.1} fps, stream {stream_fps:.1} fps, render {:.0} fps, {:.2} ms/frame; recording {duration:.2} s for a {wall:.2} s run",
        st.fps, st.render_ms
    );
    println!(
        "        restarts: worst {:.2} s (target < 5 s), {} of 3 rounds",
        worst.as_secs_f32(),
        restarts.len()
    );
    drop(engine);
    env.quiet();
    Ok(())
}

/// Five failed starts end the restarts (measured spawn count and elapsed time), the slate replaces the
/// old picture, and `retry_source` brings the source back.
fn bounded_attempts_and_retry(env: &Env) -> Result<(), String> {
    env.quiet();
    let (engine, id) = start_engine(&env.dir)?;
    wait_until("the first host", Duration::from_secs(20), || {
        shown_generation(&engine, env).filter(|_| registry_pid(id).is_some())
    })?;
    let base = env.spawns().len();
    if base == 0 {
        return Err("the stand-in host never wrote to the spawn log".into());
    }
    // Every host dies, including each restart: the budget is spent without a healthy second.
    std::fs::write(&env.crash, "all").map_err(|e| e.to_string())?;
    let t0 = Instant::now();
    let mut saw_attempt = false;
    let status = wait_until("the source to give up", Duration::from_secs(30), || {
        let info = engine.source_info(id).and_then(|(_, e)| e);
        if info.as_deref().is_some_and(|e| e.contains("attempt")) {
            saw_attempt = true;
        }
        info.filter(|e| e.contains("failed 5 times"))
    })?;
    if !saw_attempt {
        return Err("source_info never showed the attempt count while restarting".into());
    }
    let took = t0.elapsed();
    let spawned = env.spawns().len() - base;
    if spawned != MAX_ATTEMPTS as usize {
        return Err(format!(
            "{spawned} restarts for a budget of {MAX_ATTEMPTS} (spawn log)"
        ));
    }
    if took < Duration::from_secs(15) {
        return Err(format!(
            "gave up after {took:?}: the 0.5/1/2/4/8 s backoff wasn't honoured"
        ));
    }
    // Nothing more is spawned while it waits for a retry.
    std::thread::sleep(Duration::from_secs(2));
    if env.spawns().len() - base != MAX_ATTEMPTS as usize {
        return Err("a failed source kept spawning hosts".into());
    }
    // The last picture is held for 5 s, then the offline slate replaces it.
    wait_until("the offline slate", Duration::from_secs(8), || {
        sample(&engine).filter(|(_, center)| is_slate(*center))
    })?;
    let _ = std::fs::remove_file(&env.crash);
    let t1 = Instant::now();
    if !engine.retry_source(id) {
        return Err("retry_source didn't know the item".into());
    }
    wait_until("the retried host", Duration::from_secs(5), || {
        // A picture from a host spawned *after* the ones that failed (the held frame from the last
        // failed attempt must not count).
        (env.spawns().len() > base + MAX_ATTEMPTS as usize)
            .then(|| shown_generation(&engine, env))
            .flatten()
    })?;
    let retried = t1.elapsed();
    wait_until("source_info to clear", Duration::from_secs(5), || {
        engine.source_info(id).filter(|(_, e)| e.is_none())
    })?;
    println!(
        "        gave up after {:.1} s and {spawned} spawns (budget {MAX_ATTEMPTS}); slate shown; retry started a host in {:.3} s",
        took.as_secs_f32(),
        retried.as_secs_f32()
    );
    println!("        status: {status}");
    drop(engine);
    env.quiet();
    Ok(())
}

/// Dropping the engine stops every host it started: no orphans.
fn no_orphan_hosts(env: &Env) -> Result<(), String> {
    let pids = env.spawns();
    if pids.is_empty() {
        return Err("no hosts were spawned during the run".into());
    }
    wait_until("hosts to exit", Duration::from_secs(10), || {
        pids.iter()
            .copied()
            .all(|p| !process_alive(p))
            .then_some(())
    })
    .map_err(|e| {
        let alive: Vec<u32> = pids.iter().copied().filter(|p| process_alive(*p)).collect();
        format!("{e}; still alive: {alive:?}")
    })?;
    println!(
        "        {} hosts over the run, none left running",
        pids.len()
    );
    Ok(())
}
