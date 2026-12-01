//! An OBS plugin source through the bridge, on the real libobs (when OBS is
//! installed and a display is available): OBS's own Color Source renders,
//! reaches Ferrous's canvas, and takes new settings without restarting.

#![allow(clippy::field_reassign_with_default)] // tests tweak a few settings fields

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use ferrous_core::{RendererMode, SceneCollection, Settings, SourceConfig, VideoSettings};
use ferrous_engine::Engine;

fn host() -> Option<PathBuf> {
    if ferrous_obs::obs_dir().is_none() || (cfg!(unix) && std::env::var_os("DISPLAY").is_none()) {
        eprintln!("no OBS install or display; skipping");
        return None;
    }
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    assert!(Command::new(env!("CARGO"))
        .current_dir(&root)
        .args(["build", "-q", "-p", "ferrous-obs-host"])
        .status()
        .unwrap()
        .success());
    let target = std::env::var_os("CARGO_TARGET_DIR")
        .map(PathBuf::from)
        .unwrap_or(root.join("target"));
    let host = target.join("debug").join(if cfg!(windows) {
        "ferrous-obs-host.exe"
    } else {
        "ferrous-obs-host"
    });
    if !host_accepts_obs(&host) {
        eprintln!("OBS version is outside the host's supported range; skipping");
        return None;
    }
    Some(host)
}

/// The helper host rejects libobs versions it wasn't built for (30–32 today). Probe it once so a
/// newer OBS install is an environment skip instead of a 60 s black-frame failure.
fn host_accepts_obs(host: &Path) -> bool {
    let Some(obs) = ferrous_obs::obs_dir() else {
        return false;
    };
    let Ok(listener) = std::net::TcpListener::bind("127.0.0.1:0") else {
        return true;
    };
    let port = listener.local_addr().map(|a| a.port()).unwrap_or(0);
    drop(listener);
    let Ok(mut child) = Command::new(host)
        .arg("--obs-dir")
        .arg(obs)
        .arg("--media-port")
        .arg(port.to_string())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
    else {
        return true;
    };
    let deadline = Instant::now() + Duration::from_secs(8);
    loop {
        match child.try_wait() {
            Ok(Some(_)) => {
                let mut out = String::new();
                if let Some(mut stdout) = child.stdout.take() {
                    use std::io::Read;
                    let _ = stdout.read_to_string(&mut out);
                }
                return !out.contains("isn't supported");
            }
            Ok(None) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(100));
            }
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return true;
            }
        }
    }
}

fn wait_for(engine: &Engine, what: &str, f: impl Fn(&[u8]) -> bool) {
    let t = Instant::now();
    while t.elapsed() < Duration::from_secs(60) {
        if let Some(p) = engine.preview() {
            if f(&p.rgba[..4]) {
                return;
            }
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    panic!(
        "timed out waiting for {what}: {:?}",
        engine.preview().map(|p| p.rgba[..4].to_vec())
    );
}

#[test]
fn obs_color_source_runs_and_updates_live() {
    let Some(host) = host() else { return };
    std::env::set_var("FERROUS_OBS_HOST", &host);
    let mut settings = Settings::default();
    settings.video = VideoSettings {
        base_width: 320,
        base_height: 240,
        output_width: 320,
        output_height: 240,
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
    let mut scenes = SceneCollection::default();
    scenes.current_scene_mut().items.clear();
    // OBS colours are 0xAABBGGRR: opaque red.
    let red = r#"{"color": 4278190335, "width": 320, "height": 240}"#;
    let id = scenes.add_item(
        "OBS Color",
        SourceConfig::ObsPlugin {
            type_id: "color_source_v3".into(),
            name: "Color Source".into(),
            settings: red.into(),
        },
    );
    let engine = Engine::start(settings, scenes.clone());
    wait_for(&engine, "red from OBS", |p| {
        p[0] > 200 && p[1] < 40 && p[2] < 40
    });

    let pid = ferrous_obs::registry()
        .lock()
        .get(&id)
        .and_then(|w| w.upgrade())
        .map(|h| h.pid())
        .expect("host registered");
    let (props, values) = ferrous_obs::registry()
        .lock()
        .get(&id)
        .and_then(|w| w.upgrade())
        .unwrap()
        .properties()
        .unwrap();
    assert!(props.iter().any(|p| p.name == "color"), "{props:?}");
    assert_eq!(values["width"], 320);

    // New settings (blue) apply to the running plugin: same host process.
    let blue = r#"{"color": 4294901760, "width": 320, "height": 240}"#;
    if let SourceConfig::ObsPlugin { settings, .. } =
        &mut scenes.current_scene_mut().items[0].source
    {
        *settings = blue.into();
    }
    engine.set_scenes(&scenes);
    wait_for(&engine, "blue after update", |p| p[2] > 200 && p[0] < 40);
    let pid2 = ferrous_obs::registry()
        .lock()
        .get(&id)
        .and_then(|w| w.upgrade())
        .map(|h| h.pid());
    assert_eq!(pid2, Some(pid), "updated in place, not restarted");
}
