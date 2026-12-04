//! Device-loss probe (M2): drives the real engine through repeated forced GPU losses.
//!
//! ```text
//! FERROUS_FORCE_DEVICE_LOSS=N,M cargo run -p ferrous-engine --example device_loss_probe
//! ```
//!
//! Debug builds only: the hook is compiled out of release (`cfg!(debug_assertions)`), so this example
//! is meaningful only with a dev profile. It starts the engine the way the shells do, turns the shared
//! preview on, and lets the hook destroy the compositor device on rendered frame `N` and then every `M`
//! frames after it. For each of `PROBE_CYCLES` cycles (default 10) it requires:
//!
//! * the device epoch goes up by exactly one (no skipped or repeated rebuild),
//! * the shared-preview ring generation goes up (a new ring, not the retired one),
//! * the engine is not left `recovering` or `lost`, and did not fall back to the CPU,
//! * frames keep flowing afterwards (`pipeline_frames` and `fps` move),
//!
//! and over the whole run exactly one loss error event and one rebuilt event per rebuild.
//! The hook keeps firing every `M` frames, so a long VRAM hold can force extra rebuilds; the
//! probe counts those as extra cycles rather than duplicates (use `PROBE_HOLD_SECS=0` for
//! exactly `PROBE_CYCLES`).
//!
//! `FERROUS_REBUILD_STORM` defaults to `1,3` here (a loss only counts toward the CPU fallback when it
//! follows another within one second), so the cycles may be as close together as `M` allows. Set it
//! yourself to `30,3` to run the production rule, which needs the cycles more than 10 s apart.
//!
//! The probe prints `PROBE-BASELINE` after warm-up and `PROBE-AFTER` once the cycles are done, each
//! followed by a pause of `PROBE_HOLD_SECS` (default 15): sample VRAM (`gpu-probe.ps1`) and
//! `(Get-Process -Id <pid>).HandleCount` in those windows if you want an outside reading.
//!
//! The probe also measures itself, so the resource acceptance cannot regress silently: at both
//! points it reads this process's handle count (`GetProcessHandleCount`) and its dedicated video
//! memory (DXGI `QueryVideoMemoryInfo`, local segment, summed over the hardware adapters), and at
//! `PROBE-AFTER` both must be within 2 % of the baseline. The line `PROBE-RESOURCES` prints the numbers
//! and `retired_rings` lists the shared-preview rings still kept after the last rebuild (a ring that is
//! still there with `users` above 0 is a lease nobody released). Windows only.
//!
//! Each rebuild also prints `GPU rebuild resources, <phase>: ...` lines (handles, threads, dedicated
//! VRAM before the teardown poll, after it, after the old compositors are dropped, after the rings are
//! pruned and after the new ones exist), so a leak shows which phase keeps it. `FERROUS_REBUILD_EXPERIMENT=
//! shared-instance` reuses one wgpu instance for every rebuild; `WGPU_DEBUG=0 WGPU_VALIDATION=0` run
//! without the D3D12 debug layer: run the probe both ways to tell a layer cost from a real leak.
//!
//! Exit codes: 0 pass, 2 a cycle did not complete in time, 3 the epoch skipped or repeated, 4 the ring
//! generation did not advance, 5 frames stopped, 6 engine left lost/recovering or fell back to the CPU,
//! 7 event counts are wrong, 8 the hook is not configured, 9 handles or VRAM grew past 2 %.

use std::time::{Duration, Instant};

use ferrous_engine::{CanvasTarget, SharedPreview, SharedPreviewConfig, SharedPreviewFormat};

fn fail(code: i32, why: &str) -> ! {
    println!("PROBE: FAIL ({why})");
    std::process::exit(code);
}

fn announce(label: &str, secs: u64, engine: &ferrous_engine::Engine) {
    let st = engine.status();
    println!(
        "{label} pid={} epoch={} resets={} program_generation={:?} preview_generation={:?} studio_available={} fps={:.1}  (holding {secs} s: sample VRAM and HandleCount now)",
        std::process::id(),
        st.gpu_epoch,
        st.gpu_resets,
        engine.shared_target(CanvasTarget::Program).map(|p| p.generation),
        engine.shared_target(CanvasTarget::Preview).map(|p| p.generation),
        engine.studio_available(),
        st.fps
    );
}

/// The lease this probe holds on one target's newest generation. Held across the wait so the
/// target keeps composing (a target nobody holds does not compose), and released before the next
/// acquire so a retired ring can be freed.
struct Held {
    preview: SharedPreview,
}

impl Held {
    fn generation(&self) -> u64 {
        self.preview.generation
    }
}

fn release(engine: &ferrous_engine::Engine, held: &mut Option<Held>) {
    if let Some(h) = held.take() {
        let _ = engine.release_shared_preview(h.generation());
    }
}

/// What this process holds: kernel handles and dedicated video memory, in the same units the
/// acceptance uses (`Get-Process`.HandleCount; the GPU process-memory counter).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Usage {
    handles: u32,
    threads: u32,
    vram_bytes: u64,
}

impl Usage {
    fn mb(&self) -> f64 {
        self.vram_bytes as f64 / (1024.0 * 1024.0)
    }
}

fn sample() -> Option<Usage> {
    ferrous_render::process_usage().map(|u| Usage {
        handles: u.handles,
        threads: u.threads,
        vram_bytes: u.vram_bytes,
    })
}

/// Largest allowed growth over the baseline, as a fraction (the acceptance is 2 %).
const TOLERANCE: f64 = 0.02;

fn pct(after: f64, before: f64) -> f64 {
    if before > 0.0 {
        (after - before) / before * 100.0
    } else {
        0.0
    }
}

/// Whether `after` is within [`TOLERANCE`] of `base`, in both counters (growth or shrinkage).
fn within(base: Usage, after: Usage) -> bool {
    let h = (f64::from(after.handles) - f64::from(base.handles)).abs()
        <= TOLERANCE * f64::from(base.handles);
    let v = (after.vram_bytes as f64 - base.vram_bytes as f64).abs()
        <= TOLERANCE * base.vram_bytes as f64;
    h && v
}

/// Reads the usage until it is within tolerance of the baseline, for at most three seconds: the
/// driver hands freed video memory back a moment after the last release, and the hook can have
/// started another rebuild. The last reading is returned either way.
fn settle(base: Usage) -> Option<Usage> {
    let started = Instant::now();
    loop {
        let now = sample()?;
        if within(base, now) || started.elapsed() > Duration::from_secs(3) {
            return Some(now);
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

fn main() {
    let spec = std::env::var("FERROUS_FORCE_DEVICE_LOSS").unwrap_or_default();
    let Some(force) = ferrous_render::ForceLoss::parse(&spec).filter(|f| f.every.is_some()) else {
        fail(
            8,
            "set FERROUS_FORCE_DEVICE_LOSS=N,M (a first frame and a repeat interval) in a debug build",
        );
    };
    let cycles: u64 = std::env::var("PROBE_CYCLES")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(10);
    let hold_secs: u64 = std::env::var("PROBE_HOLD_SECS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(15);
    if std::env::var_os("FERROUS_REBUILD_STORM").is_none() {
        std::env::set_var("FERROUS_REBUILD_STORM", "1,3");
    }
    // Each rebuild prints its handles/threads/VRAM per phase on stderr (`GPU rebuild resources, ...`).
    if std::env::var_os("FERROUS_REBUILD_TRACE").is_none() {
        std::env::set_var("FERROUS_REBUILD_TRACE", "1");
    }

    // The first DXGI/handle query loads its libraries; do that before the baseline is read.
    let _ = sample();

    let settings = ferrous_core::Settings::default();
    let scenes = ferrous_core::SceneCollection::default();
    let engine = ferrous_engine::Engine::start(settings, scenes);
    // Both targets, both held: the point of the run is that one epoch republishes the program and
    // the preview ring, and neither is left on a dead generation.
    engine.set_studio_scene(Some(0));
    for (target, max_fps) in [(CanvasTarget::Program, 0), (CanvasTarget::Preview, 30)] {
        engine.set_shared_target(
            target,
            Some(SharedPreviewConfig {
                width: 0,
                height: 0,
                format: SharedPreviewFormat::Bgra8,
                max_fps,
                consumers: 1,
            }),
        );
    }
    let wait_available = Instant::now();
    while !engine.studio_available() && wait_available.elapsed() < Duration::from_secs(10) {
        std::thread::sleep(Duration::from_millis(50));
    }
    if !engine.studio_available() {
        fail(
            10,
            "studio mode is unavailable: this probe needs a compositor that can host a ring",
        );
    }

    // Keep one lease per target, always on the newest generation.
    let mut held: [Option<Held>; CanvasTarget::COUNT] = [None, None];
    let acquire_latest = |held: &mut [Option<Held>; CanvasTarget::COUNT],
                          engine: &ferrous_engine::Engine| {
        for target in CanvasTarget::ALL {
            let index = target.index();
            let current = engine.shared_target(target).map(|p| p.generation);
            if current.is_none() || held[index].as_ref().map(Held::generation) == current {
                continue;
            }
            release(engine, &mut held[index]);
            held[index] = engine
                .acquire_shared_target(target)
                .map(|preview| Held { preview });
        }
    };
    let full = |held: &[Option<Held>; CanvasTarget::COUNT]| held.iter().all(Option::is_some);

    // Nothing is lost before frame N, so this is the baseline: epoch 1, two rings.
    let warm = Instant::now();
    while warm.elapsed() < Duration::from_secs(20) {
        acquire_latest(&mut held, &engine);
        if full(&held) && engine.shared_target(CanvasTarget::Program).is_some() {
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    if !full(&held) {
        fail(11, "both shared targets did not publish a generation");
    }
    let st = engine.status();
    if st.gpu_epoch != 1 || st.gpu_resets != 0 {
        if st.gpu_resets != 0 {
            println!("note: the first loss already happened during warm-up (N is small)");
        } else {
            fail(
                3,
                &format!("epoch at start is {}, expected 1", st.gpu_epoch),
            );
        }
    }
    announce("PROBE-BASELINE", hold_secs, &engine);
    // A compositor allocates its caches, the preview ring and the capture path lazily over the
    // first seconds; a baseline read then is cold and makes every rebuild look like it leaked
    // (the rebuild path is what touches those resources). Wait until the process stops moving
    // (three identical readings a second apart, at most 30 s) so the baseline is the steady
    // state the rebuilds return to.
    let mut prev = sample();
    let mut stable = 0;
    let settled = Instant::now();
    while stable < 3 && settled.elapsed() < Duration::from_secs(30) {
        std::thread::sleep(Duration::from_secs(1));
        let now = sample();
        if now.is_some() && now == prev {
            stable += 1;
        } else {
            stable = 0;
            prev = now;
        }
    }
    if let Some(p) = prev {
        println!(
            "PROBE-WARM steady state: handles={} threads={} vram={:.1} MB",
            p.handles,
            p.threads,
            p.mb()
        );
    }
    let baseline = prev;
    if let Some(b) = baseline {
        println!(
            "PROBE-RESOURCES baseline: handles={} threads={} vram={:.1} MB",
            b.handles,
            b.threads,
            b.mb()
        );
    } else {
        println!("PROBE-RESOURCES baseline: unavailable (needs Windows); the 2 % gate is skipped");
    }
    std::thread::sleep(Duration::from_secs(hold_secs));

    let every = force.every.unwrap_or(60) as f64;
    // 30 fps is the slowest rate the default settings run at; double it for slack.
    let per_cycle = Duration::from_secs_f64(2.0 * every / 30.0 + 10.0);
    let mut epoch = engine.status().gpu_epoch;
    let mut generation = engine
        .shared_target(CanvasTarget::Program)
        .map(|p| p.generation)
        .unwrap_or(0);
    let mut preview_generation = engine
        .shared_target(CanvasTarget::Preview)
        .map(|p| p.generation)
        .unwrap_or(0);
    let (mut loss_events, mut rebuilt_events) = (0u64, 0u64);
    let mut done = 0u64;

    while done < cycles {
        let started = Instant::now();
        // Wait for the next epoch.
        let next = loop {
            for e in engine.drain_events() {
                match e {
                    ferrous_engine::EngineEvent::Error(m) if m.contains("GPU device") => {
                        loss_events += 1
                    }
                    ferrous_engine::EngineEvent::Info(m)
                        if m.contains("GPU compositor was rebuilt") =>
                    {
                        rebuilt_events += 1
                    }
                    ferrous_engine::EngineEvent::Error(m) if m.contains("CPU compositor") => {
                        fail(6, &format!("fell back to the CPU: {m}"))
                    }
                    _ => {}
                }
            }
            let st = engine.status();
            if st.gpu_epoch != epoch && !st.gpu_recovering {
                break st;
            }
            if started.elapsed() > per_cycle + Duration::from_secs(force.first / 30 + 1) {
                fail(
                    2,
                    &format!("cycle {} did not complete (epoch still {epoch})", done + 1),
                );
            }
            std::thread::sleep(Duration::from_millis(20));
        };
        if next.gpu_epoch != epoch + 1 {
            fail(
                3,
                &format!("epoch went {} -> {} (expected +1)", epoch, next.gpu_epoch),
            );
        }
        epoch = next.gpu_epoch;
        if next.gpu_cpu_fallback || next.gpu_device_lost || next.gpu_recovering {
            fail(6, "engine left lost/recovering or fell back to the CPU");
        }
        // Both new rings appear on the first frames after the rebuild, and the probe re-acquires
        // them: neither target may be left on a dead generation.
        let ring = Instant::now();
        let (new_generation, new_preview_generation) = loop {
            acquire_latest(&mut held, &engine);
            let program = engine
                .shared_target(CanvasTarget::Program)
                .map(|p| p.generation);
            let preview = engine
                .shared_target(CanvasTarget::Preview)
                .map(|p| p.generation);
            if let (Some(program), Some(preview)) = (program, preview) {
                if program > generation && preview > preview_generation {
                    break (program, preview);
                }
            }
            if ring.elapsed() > Duration::from_secs(5) {
                fail(
                    4,
                    &format!(
                        "ring generations stayed {generation}/{preview_generation} after epoch {epoch}"
                    ),
                );
            }
            std::thread::sleep(Duration::from_millis(20));
        };
        generation = new_generation;
        preview_generation = new_preview_generation;
        if !full(&held) {
            fail(12, "a target was republished but could not be re-acquired");
        }
        if !engine.studio_available() {
            fail(10, "studio mode went unavailable after the rebuild");
        }
        // Frames keep flowing: the counter moves within two status periods.
        let frames_before = engine.status().pipeline_frames;
        let flow = Instant::now();
        while engine.status().pipeline_frames <= frames_before {
            if flow.elapsed() > Duration::from_secs(3) {
                fail(5, "pipeline_frames stopped after the rebuild");
            }
            acquire_latest(&mut held, &engine);
            std::thread::sleep(Duration::from_millis(50));
        }
        done += 1;
        println!(
            "cycle {done}/{cycles}: epoch {epoch}, program generation {generation}, preview generation {preview_generation}, fps {:.1}, rebuild #{}",
            engine.status().fps,
            engine.status().gpu_resets
        );
    }

    // Let the final leases go so the retired rings can be freed before the resource gate.
    for target in CanvasTarget::ALL {
        release(&engine, &mut held[target.index()]);
    }
    let _ = ferrous_render::prune_retired_shared_rings();

    // The last events may still be in the queue.
    std::thread::sleep(Duration::from_millis(300));
    for e in engine.drain_events() {
        match e {
            ferrous_engine::EngineEvent::Error(m) if m.contains("GPU device") => loss_events += 1,
            ferrous_engine::EngineEvent::Info(m) if m.contains("GPU compositor was rebuilt") => {
                rebuilt_events += 1
            }
            _ => {}
        }
    }
    let st = engine.status();
    println!(
        "FINAL epoch={} resets={} cpu_fallback={} fps={:.1} lagged={} loss_events={loss_events} rebuilt_events={rebuilt_events}",
        st.gpu_epoch, st.gpu_resets, st.gpu_cpu_fallback, st.fps, st.lagged_frames
    );
    // One loss and one rebuilt event per actual rebuild. The hook keeps firing every `M`
    // frames, so a long VRAM hold can force extra cycles beyond the requested count; those
    // are additional rebuilds, not duplicate events, and `resets` is the authority.
    if loss_events != st.gpu_resets || rebuilt_events != st.gpu_resets || st.gpu_resets < cycles {
        fail(
            7,
            &format!(
                "expected one loss and one rebuilt event per rebuild (>= {cycles} rebuilds), saw {loss_events} / {rebuilt_events} events for {} resets",
                st.gpu_resets
            ),
        );
    }
    if st.gpu_resets > cycles {
        println!(
            "note: the hook forced {} extra cycles during the holds (set PROBE_HOLD_SECS=0 to count exactly {cycles})",
            st.gpu_resets - cycles
        );
    }
    if st.fps <= 0.0 {
        fail(5, "fps is 0 at the end");
    }
    announce("PROBE-AFTER", hold_secs, &engine);
    let after = baseline.and_then(settle);
    let rings = ferrous_render::retired_shared_rings();
    if let (Some(b), Some(a)) = (baseline, after) {
        println!(
            "PROBE-RESOURCES after: handles={} ({:+}, {:+.2} %) threads={} ({:+}) vram={:.1} MB ({:+.1} MB, {:+.2} %); limit {:.0} %; retired_rings={:?}",
            a.handles,
            i64::from(a.handles) - i64::from(b.handles),
            pct(f64::from(a.handles), f64::from(b.handles)),
            a.threads,
            i64::from(a.threads) - i64::from(b.threads),
            a.mb(),
            a.mb() - b.mb(),
            pct(a.vram_bytes as f64, b.vram_bytes as f64),
            TOLERANCE * 100.0,
            rings
        );
    }
    std::thread::sleep(Duration::from_secs(hold_secs));
    if let (Some(b), Some(a)) = (baseline, after) {
        if !within(b, a) {
            fail(
                9,
                &format!(
                    "resources grew over the {} rebuilds: handles {} -> {}, VRAM {:.1} -> {:.1} MB (limit {:.0} %)",
                    st.gpu_resets,
                    b.handles,
                    a.handles,
                    b.mb(),
                    a.mb(),
                    TOLERANCE * 100.0
                ),
            );
        }
    }
    println!(
        "PROBE: PASS ({cycles} forced cycles: epoch 1 -> {}, ring generation advanced each time, {:.1} fps)",
        st.gpu_epoch, st.fps
    );
}
