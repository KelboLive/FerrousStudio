//! Studio availability is a runtime fact of the renderer, not a build constant.
//!
//! `docs/archive/PLAN-STUDIO-RENDER.md` §6.4: the FFI reports `available:true` only when the active renderer
//! can host the preview target's shared ring. A CPU compositor cannot, so studio mode must stay
//! unavailable, `ferrous_studio_set_enabled(1)` must be refused (the FFI maps that to
//! `FERROUS_E_UNSUPPORTED`), and the remote dispatcher keeps answering its three studio requests with
//! 506 because the host never reports studio mode as enabled.
//!
//! The positive half (a DX12 compositor flips the bit and publishes the ring) needs a GPU and is
//! covered by the render crate's `shared_preview_tests` and by `device_loss_probe`.

use std::time::{Duration, Instant};

use ferrous_core::{RendererMode, SceneCollection, Settings, VideoSettings};
use ferrous_engine::{Engine, StudioError};

#[allow(clippy::field_reassign_with_default)] // the settings shape the rest of the tests use
#[test]
fn a_cpu_renderer_reports_studio_unavailable_and_refuses_to_enable_it() {
    let mut settings = Settings::default();
    settings.video = VideoSettings {
        base_width: 320,
        base_height: 180,
        output_width: 320,
        output_height: 180,
        fps: 30,
        renderer: RendererMode::Cpu,
        vertical: None,
        conversion: Default::default(),
        gpu_priority: false,
        zero_copy_encoding: false,
        gpu_preview: false,
        gpu_link_frames: false,
    };
    settings.audio.desktop_enabled = false;
    settings.audio.mic_enabled = false;
    let engine = Engine::start(settings, SceneCollection::default());

    // The availability bit is written by the render loop's compositor probe. A CPU compositor can
    // never set it, but wait for the probe to have run before asserting the negative.
    let warm = Instant::now();
    while engine.status().renderer.is_empty() && warm.elapsed() < Duration::from_secs(5) {
        std::thread::sleep(Duration::from_millis(20));
    }

    assert!(
        !engine.studio_available(),
        "the CPU compositor cannot publish a preview ring"
    );
    let snapshot = engine.studio_snapshot();
    assert!(!snapshot.available);
    assert!(!snapshot.enabled);
    assert_eq!(
        engine.set_studio_enabled(true),
        Err(StudioError::Unavailable),
        "enabling would start a compose for a pane that can never appear"
    );
    // Turning it off is always allowed (and a no-op while it was never on).
    assert!(engine.set_studio_enabled(false).is_ok());
}
