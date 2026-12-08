//! The shared preview ring's consumer protocol at the [`Engine`] boundary: a shell takes a lease per
//! painted frame, the lease keeps the generation alive, releasing it ends nobody else's hold, and
//! the ring keeps publishing while no picture is read back to the CPU.
//!
//! The compositor-level half (no BGRA read-back and a flat pipeline while a ring serves the pane) is
//! `ferrous_render::gpu::shared_preview_tests::a_held_studio_preview_reads_no_program_bgra_and_keeps_the_pipeline`.
//! This one is the engine's bookkeeping: happy-path acquire/release, a refused second lease, and the
//! read-back counters over a running renderer.
//!
//! Skips (with a line on stderr) on a machine without a Direct3D 12 adapter.

use std::time::{Duration, Instant};

use ferrous_core::{SceneCollection, Settings, VideoSettings};
use ferrous_engine::{
    CanvasTarget, Engine, PreviewConfig, SharedPreviewConfig, SharedPreviewFormat,
};

#[allow(clippy::field_reassign_with_default)] // the settings shape the other engine tests use
fn gpu_settings() -> Settings {
    let mut settings = Settings::default();
    settings.video = VideoSettings {
        base_width: 320,
        base_height: 180,
        output_width: 320,
        output_height: 180,
        fps: 30,
        renderer: Default::default(),
        vertical: None,
        conversion: Default::default(),
        gpu_priority: false,
        zero_copy_encoding: false,
        gpu_preview: false,
        gpu_link_frames: false,
    };
    settings.audio.desktop_enabled = false;
    settings.audio.mic_enabled = false;
    settings
}

fn wait_for<T>(timeout: Duration, mut poll: impl FnMut() -> Option<T>) -> Option<T> {
    let start = Instant::now();
    while start.elapsed() < timeout {
        if let Some(value) = poll() {
            return Some(value);
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    poll()
}

#[test]
fn a_ring_lease_is_released_and_the_read_back_stays_zero_while_it_serves() {
    let engine = Engine::start(gpu_settings(), SceneCollection::default());

    // The support bit is written by the render loop's compositor probe, after the renderer exists.
    let warm = Instant::now();
    while engine.status().renderer.is_empty() && warm.elapsed() < Duration::from_secs(10) {
        std::thread::sleep(Duration::from_millis(20));
    }
    let support = engine.shared_preview_support();
    if !support.supported {
        eprintln!(
            "skip shared preview lease test: {}",
            support.reason.unwrap_or_else(|| "no ring".into())
        );
        return;
    }

    // The pane is on screen: the shell asks for the program ring and stops asking for CPU pixels.
    engine.set_preview_config(PreviewConfig {
        enabled: false,
        main: false,
        vertical: false,
        max_fps: 0,
        width: 320,
        vertical_width: 180,
    });
    engine.set_shared_target(
        CanvasTarget::Program,
        Some(SharedPreviewConfig {
            width: 320,
            height: 180,
            format: SharedPreviewFormat::Bgra8,
            max_fps: 0,
            consumers: 1,
        }),
    );

    let published = wait_for(Duration::from_secs(10), || {
        engine.shared_target(CanvasTarget::Program)
    })
    .expect("the ring published a first slot");
    assert!(
        published.handle != 0,
        "a published slot carries an NT handle"
    );
    assert_eq!(published.consumers, 1, "one consumer, as requested");
    assert_eq!(published.free_value, published.signal_value + 1);

    // The ring publishes while no picture reaches the CPU. Nothing is leased here on purpose: a
    // lease holds a slot until the consumer's `free` signal, which this test does not send (that
    // half needs the consumer's own wgpu queue and lives in the render crate's `d3d12_import`
    // test). Three unfreed leases would back-pressure the producer on the GPU, which is the
    // protocol working, not the property under test.
    //
    // Let the preview-config change land and the status fold its counters in: the status is
    // refreshed once a second, and the render loop may have composed a frame or two at its startup
    // default (preview on) before the ring request reached it. Neither is what this window measures.
    let settle = Instant::now();
    while engine.pipeline_counters().1 == 0 && settle.elapsed() < Duration::from_secs(5) {
        std::thread::sleep(Duration::from_millis(50));
    }
    std::thread::sleep(Duration::from_millis(1200));
    let (before, frames_before) = engine.pipeline_counters();
    std::thread::sleep(Duration::from_millis(2500));
    let (after, frames_after) = engine.pipeline_counters();
    let latest = engine
        .shared_target(CanvasTarget::Program)
        .expect("still published");
    assert!(
        frames_after > frames_before,
        "the renderer ran ({frames_before} -> {frames_after} frames)"
    );
    assert!(
        latest.serial > published.serial,
        "the ring published new frames while a pane was on it ({} -> {})",
        published.serial,
        latest.serial
    );
    assert_eq!(
        after.readbacks - before.readbacks,
        0,
        "no read-back of any kind while the pane is ring-served"
    );
    assert_eq!(
        after.bgra_readbacks - before.bgra_readbacks,
        0,
        "no BGRA read-back while the pane is ring-served"
    );

    // A lease, as the shell takes one per painted frame.
    let lease = engine
        .acquire_shared_target(CanvasTarget::Program)
        .expect("a published ring can be leased");
    assert_eq!(lease.generation, latest.generation);
    assert!(lease.serial >= latest.serial);
    assert_eq!(lease.lifetime.consumers(), 1, "one external lease");
    assert!(
        lease.lifetime.users() >= 2,
        "the publication hold plus the lease"
    );

    // The generation is configured for one consumer: a second window is refused rather than handed
    // a fence the ring does not serve.
    assert!(
        engine
            .acquire_shared_target(CanvasTarget::Program)
            .is_none(),
        "a one-consumer generation refuses a second lease"
    );

    // Release, twice: the second release of the same lease is refused, and it must not take the
    // publication hold (or another consumer's lease) with it.
    assert!(engine.release_shared_preview(lease.generation));
    assert_eq!(lease.lifetime.consumers(), 0, "the lease is released");
    assert!(
        lease.lifetime.in_use(),
        "the engine's publication hold keeps the generation alive"
    );
    assert!(
        !engine.release_shared_preview(lease.generation),
        "a generation with no outstanding lease is not released again"
    );
    assert!(engine.shared_target(CanvasTarget::Program).is_some());

    engine.set_shared_target(CanvasTarget::Program, None);
}
