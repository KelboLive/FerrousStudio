//! The virtual camera's ownership on Windows.
//!
//! The camera is a Media Foundation COM object, so it is created, started and removed on one
//! dedicated engine thread that initializes its own MTA apartment. This test drives that thread
//! through start → stop → start on the same engine handle and fails (rather than hangs) if a stop
//! deadlocks or leaves the camera reporting active. On a machine without the camera source the
//! documented error path is asserted instead: the start fails, nothing is left active, and a retry
//! reports the same failure.
#![cfg(windows)]
#![allow(clippy::field_reassign_with_default)] // tests tweak a few settings fields

use std::sync::mpsc;
use std::time::Duration;

use ferrous_core::{RendererMode, SceneCollection, Settings, SourceConfig, VideoSettings};
use ferrous_engine::Engine;

fn settings() -> Settings {
    let mut settings = Settings::default();
    settings.video = VideoSettings {
        base_width: 64,
        base_height: 64,
        output_width: 64,
        output_height: 64,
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
    settings
}

fn scenes() -> SceneCollection {
    let mut scenes = SceneCollection::default();
    scenes.add_item(
        "Bars",
        SourceConfig::TestPattern {
            width: 64,
            height: 64,
        },
    );
    scenes
}

/// Runs `f` on a helper thread and fails if it does not finish, so a deadlocked camera start or
/// stop is a test failure instead of a stuck suite. The engine is moved in and returned.
fn within<T: Send + 'static>(what: &str, f: impl FnOnce() -> T + Send + 'static) -> T {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(f());
    });
    match rx.recv_timeout(Duration::from_secs(60)) {
        Ok(value) => value,
        Err(_) => panic!("{what} did not finish within 60 s (deadlock?)"),
    }
}

#[test]
fn vcam_start_stop_start_is_clean() {
    let engine = Engine::start(settings(), scenes());
    let engine = within("virtual-camera start/stop", move || {
        let mut engine = engine;
        match engine.start_virtual_camera() {
            Ok(()) => {
                eprintln!("virtual camera registered; running start -> stop -> start");
                assert!(engine.is_virtual_camera_active());
                // The camera is fed by the render loop, so a pipeline apply must be refused while
                // it is on and must name it.
                let mut changed = engine.settings().clone();
                changed.video.base_width += 2;
                let error = engine
                    .apply_settings(changed)
                    .expect_err("a pipeline apply is refused while the camera is live");
                assert!(
                    format!("{error:#}").contains("the virtual camera"),
                    "{error:#}"
                );
                assert!(engine.is_virtual_camera_active());
                // The stop joins the camera's own thread, which removes the registration before it
                // exits, so the same handle can start again immediately.
                drop(engine.stop_virtual_camera());
                assert!(
                    !engine.is_virtual_camera_active(),
                    "the stop left the camera active"
                );
                engine
                    .start_virtual_camera()
                    .expect("the camera starts again after a stop");
                assert!(engine.is_virtual_camera_active());
                drop(engine.stop_virtual_camera());
                assert!(
                    !engine.is_virtual_camera_active(),
                    "the second stop left the camera active"
                );
            }
            Err(error) => {
                // Documented error path: Windows 11 and the installed camera source are required.
                // A failure must leave no half-started output behind, and retrying must report the
                // same thing instead of hanging on a thread that was never joined.
                eprintln!(
                    "virtual camera unavailable; checking the documented error path: {error:#}"
                );
                let message = format!("{error:#}");
                assert!(message.contains("virtual camera"), "{message}");
                assert!(!engine.is_virtual_camera_active());
                assert!(
                    engine.start_virtual_camera().is_err(),
                    "a retry reports the same failure"
                );
                assert!(!engine.is_virtual_camera_active());
            }
        }
        engine
    });
    drop(engine);
}
