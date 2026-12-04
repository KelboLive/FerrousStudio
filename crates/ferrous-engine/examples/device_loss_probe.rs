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
//! `(Get-Process -Id <pid>).HandleCount` in those windows; the two should agree within 2 %.
//!
//! Exit codes: 0 pass, 2 a cycle did not complete in time, 3 the epoch skipped or repeated, 4 the ring
//! generation did not advance, 5 frames stopped, 6 engine left lost/recovering or fell back to the CPU,
//! 7 event counts are wrong, 8 the hook is not configured.

use std::time::{Duration, Instant};

fn fail(code: i32, why: &str) -> ! {
    println!("PROBE: FAIL ({why})");
    std::process::exit(code);
}

fn hold(label: &str, secs: u64, engine: &ferrous_engine::Engine) {
    let st = engine.status();
    println!(
        "{label} pid={} epoch={} resets={} ring_generation={:?} fps={:.1}  (holding {secs} s: sample VRAM and HandleCount now)",
        std::process::id(),
        st.gpu_epoch,
        st.gpu_resets,
        engine.shared_preview().map(|p| p.generation),
        st.fps
    );
    std::thread::sleep(Duration::from_secs(secs));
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

    let settings = ferrous_core::Settings::default();
    let scenes = ferrous_core::SceneCollection::default();
    let engine = ferrous_engine::Engine::start(settings, scenes);
    engine.set_shared_preview(Some(ferrous_engine::SharedPreviewConfig {
        width: 0,
        height: 0,
        format: ferrous_engine::SharedPreviewFormat::Bgra8,
    }));

    // Nothing is lost before frame N, so this is the baseline: epoch 1, one ring.
    let warm = Instant::now();
    while engine.shared_preview().is_none() && warm.elapsed() < Duration::from_secs(20) {
        std::thread::sleep(Duration::from_millis(50));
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
    hold("PROBE-BASELINE", hold_secs, &engine);

    let every = force.every.unwrap_or(60) as f64;
    // 30 fps is the slowest rate the default settings run at; double it for slack.
    let per_cycle = Duration::from_secs_f64(2.0 * every / 30.0 + 10.0);
    let mut epoch = engine.status().gpu_epoch;
    let mut generation = engine.shared_preview().map(|p| p.generation).unwrap_or(0);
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
        // The new ring appears on the first frame after the rebuild.
        let ring = Instant::now();
        let new_generation = loop {
            if let Some(p) = engine.shared_preview() {
                if p.generation > generation {
                    break p.generation;
                }
            }
            if ring.elapsed() > Duration::from_secs(5) {
                fail(
                    4,
                    &format!("ring generation stayed {generation} after epoch {epoch}"),
                );
            }
            std::thread::sleep(Duration::from_millis(20));
        };
        generation = new_generation;
        // Frames keep flowing: the counter moves within two status periods.
        let frames_before = engine.status().pipeline_frames;
        let flow = Instant::now();
        while engine.status().pipeline_frames <= frames_before {
            if flow.elapsed() > Duration::from_secs(3) {
                fail(5, "pipeline_frames stopped after the rebuild");
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        done += 1;
        println!(
            "cycle {done}/{cycles}: epoch {epoch}, ring generation {generation}, fps {:.1}, rebuild #{}",
            engine.status().fps,
            engine.status().gpu_resets
        );
    }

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
    hold("PROBE-AFTER", hold_secs, &engine);
    println!(
        "PROBE: PASS ({cycles} forced cycles: epoch 1 -> {}, ring generation advanced each time, {:.1} fps)",
        st.gpu_epoch, st.fps
    );
}
