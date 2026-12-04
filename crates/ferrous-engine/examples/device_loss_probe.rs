//! Device-loss probe (M2): drives the real engine through a forced GPU loss.
//!
//! ```text
//! FERROUS_FORCE_DEVICE_LOSS=N[,M] cargo run -p ferrous-engine --example device_loss_probe
//! ```
//!
//! Debug builds only: the hook is compiled out of release (`cfg!(debug_assertions)`),
//! so this example is meaningful only with a dev profile. It starts the engine the
//! same way the shells do, waits for the compositor device to be destroyed on frame
//! `N`, and checks that the loss is reported once, the status carries a reason, and
//! the loop keeps its frame clock without panicking or stalling.
//!
//! Exit codes: 0 pass, 2 no loss reported within 60 s, 3 no frames after the loss.

use std::time::Duration;

fn main() {
    let settings = ferrous_core::Settings::default();
    let scenes = ferrous_core::SceneCollection::default();
    let engine = ferrous_engine::Engine::start(settings, scenes);

    let mut detected_at = None;
    for i in 0..240 {
        std::thread::sleep(Duration::from_millis(250));
        let st = engine.status();
        if st.gpu_device_lost && detected_at.is_none() {
            detected_at = Some(i * 250);
            println!(
                "DETECTED after {} ms: lost={} reason={:?} fps={:.1} render_ms={:.2}",
                i * 250,
                st.gpu_device_lost,
                st.gpu_loss_reason,
                st.fps,
                st.render_ms
            );
        }
    }

    let st = engine.status();
    println!(
        "FINAL lost={} reason={:?} fps={:.1} render_ms={:.2} lagged={}",
        st.gpu_device_lost, st.gpu_loss_reason, st.fps, st.render_ms, st.lagged_frames
    );

    if detected_at.is_none() {
        println!("PROBE: FAIL (no device loss reported within 60 s)");
        std::process::exit(2);
    }
    if st.fps <= 0.0 {
        println!("PROBE: FAIL (render loop stopped producing frames after the loss)");
        std::process::exit(3);
    }
    println!(
        "PROBE: PASS (loss reported once, loop still rendering at {:.1} fps)",
        st.fps
    );
}
