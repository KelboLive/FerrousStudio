//! One-file bug report: version, environment, adapters, encoder probe, redacted settings and the
//! recent logs, zipped for attaching to an issue.
//!
//! Secrets are removed before anything is written. Paths, device names and log lines are kept
//! because they are what makes a report useful; the README inside the zip says so.

use std::fmt::Write as _;
use std::io::Write as _;
use std::path::Path;

use ferrous_core::{Scene, Settings};
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipWriter};

use crate::settings_ui::ProbeState;

/// What the bundle is made from; the app fills this from its live state.
pub struct Inputs<'a> {
    pub settings: &'a Settings,
    pub probe: &'a ProbeState,
    pub monitors: &'a [ferrous_capture::MonitorInfo],
    pub scenes: &'a [Scene],
    pub renderer: &'a str,
    pub fps: f32,
    pub lagged_frames: u64,
    pub recording: bool,
    pub recording_path: Option<&'a Path>,
    pub streaming: bool,
    pub ffmpeg: &'a Path,
}

/// Writes the zip at `path`, replacing it if it exists.
pub fn save(inputs: &Inputs<'_>, path: &Path) -> anyhow::Result<()> {
    let file = std::fs::File::create(path)?;
    let mut zip = ZipWriter::new(file);
    let options = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);

    text(&mut zip, options, "README.txt", &readme())?;
    text(&mut zip, options, "summary.txt", &summary(inputs))?;
    text(
        &mut zip,
        options,
        "settings.json",
        &settings_json(inputs.settings)?,
    )?;
    text(&mut zip, options, "encoders.txt", &encoders(inputs.probe))?;
    text(&mut zip, options, "gpu.txt", &gpu())?;
    text(&mut zip, options, "scenes.txt", &scenes(inputs.scenes))?;

    let config = ferrous_core::paths::config_dir();
    for (name, file) in [
        ("logs/ferrous-studio.log", "ferrous-studio.log"),
        (
            "logs/ferrous-studio.previous.log",
            "ferrous-studio.previous.log",
        ),
    ] {
        copy_if_present(&mut zip, options, name, &config.join(file))?;
    }
    let mut crashes: Vec<_> = std::fs::read_dir(&config)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| {
            e.file_name().to_string_lossy().starts_with("crash-")
                && e.file_name().to_string_lossy().ends_with(".txt")
        })
        .collect();
    crashes.sort_by_key(|e| e.metadata().and_then(|m| m.modified()).ok());
    for entry in crashes.iter().rev().take(5) {
        copy_if_present(
            &mut zip,
            options,
            &format!("crashes/{}", entry.file_name().to_string_lossy()),
            &entry.path(),
        )?;
    }

    zip.finish()?;
    Ok(())
}

fn text(
    zip: &mut ZipWriter<std::fs::File>,
    options: SimpleFileOptions,
    name: &str,
    body: &str,
) -> anyhow::Result<()> {
    zip.start_file(name, options)?;
    zip.write_all(body.as_bytes())?;
    Ok(())
}

fn copy_if_present(
    zip: &mut ZipWriter<std::fs::File>,
    options: SimpleFileOptions,
    name: &str,
    path: &Path,
) -> anyhow::Result<()> {
    let Ok(body) = std::fs::read(path) else {
        return Ok(());
    };
    zip.start_file(name, options)?;
    zip.write_all(&body)?;
    Ok(())
}

fn readme() -> String {
    String::from(
        "Ferrous Studio diagnostics\n\n\
         Created by Help -> Save diagnostics. It is meant to be attached to a bug report.\n\n\
         Removed: stream keys, pairing PINs, passwords, tokens and other account secrets.\n\
         Kept: the version, Windows and adapter information, monitors, encoder results, GPU\n\
         scheduling and capture adapters (read-only: no setting is changed), settings\n\
         (with the secrets above replaced by [redacted]), scene and source counts, and the current\n\
         and previous logs plus up to five crash reports.\n\n\
         Paths, device names and log lines can still contain your Windows user name or the names of\n\
         programs on screen. Please open the zip and check it before sharing it publicly.\n\n\
         Report an issue: https://github.com/KelboLive/FerrousStudio/issues\n",
    )
}

fn summary(inputs: &Inputs<'_>) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "Ferrous Studio {}", env!("CARGO_PKG_VERSION"));
    let _ = writeln!(
        out,
        "OS: {} / {}",
        std::env::consts::OS,
        std::env::consts::ARCH
    );
    let _ = writeln!(out, "Renderer: {}", inputs.renderer);
    let _ = writeln!(
        out,
        "FPS: {:.1}, lagged frames: {}",
        inputs.fps, inputs.lagged_frames
    );
    let _ = writeln!(
        out,
        "Recording: {}",
        if inputs.recording { "active" } else { "no" }
    );
    if let Some(path) = inputs.recording_path {
        let _ = writeln!(out, "Recording path: {}", path.display());
    }
    let _ = writeln!(
        out,
        "Streaming: {}",
        if inputs.streaming { "active" } else { "no" }
    );
    let _ = writeln!(out, "FFmpeg: {}", inputs.ffmpeg.display());
    let _ = writeln!(out, "Scenes: {}", inputs.scenes.len());
    let _ = writeln!(
        out,
        "Sources: {}",
        inputs.scenes.iter().map(|s| s.items.len()).sum::<usize>()
    );
    let _ = writeln!(out, "Monitors:");
    for m in inputs.monitors {
        let _ = writeln!(out, "  {}: {}x{}", m.name, m.width, m.height);
    }
    let _ = writeln!(
        out,
        "Vertical canvas: {}",
        match inputs.settings.video.vertical {
            Some((w, h)) => format!("{w}x{h}"),
            None => "off".to_string(),
        }
    );
    let _ = writeln!(out, "Simple mode: {}", inputs.settings.ui.simple_mode);
    let _ = writeln!(out, "Theme: {}", inputs.settings.ui.theme);
    out
}

fn settings_json(settings: &Settings) -> anyhow::Result<String> {
    let mut value = serde_json::to_value(settings)?;
    redact(&mut value);
    Ok(serde_json::to_string_pretty(&value)?)
}

/// Replaces every password, PIN, key or token value, at any depth, with `[redacted]`.
fn redact(value: &mut serde_json::Value) {
    match value {
        serde_json::Value::Object(map) => {
            for (key, value) in map.iter_mut() {
                if is_secret(key) {
                    *value = serde_json::Value::String("[redacted]".into());
                } else {
                    redact(value);
                }
            }
        }
        serde_json::Value::Array(items) => {
            for value in items {
                redact(value);
            }
        }
        _ => {}
    }
}

fn is_secret(key: &str) -> bool {
    let key = key.to_ascii_lowercase();
    matches!(
        key.as_str(),
        "key" | "keys" | "pin" | "password" | "token" | "secret"
    ) || ["_key", "_keys", "_pin", "_password", "_token", "_secret"]
        .iter()
        .any(|suffix| key.ends_with(suffix))
}

fn encoders(probe: &ProbeState) -> String {
    match probe {
        ProbeState::Running => "The encoder probe is still running.\n".to_string(),
        ProbeState::Failed(e) => format!("The encoder probe failed: {e}\n"),
        ProbeState::Done(r) => {
            let mut out = format!("FFmpeg: {}\n\nWorking encoders:\n", r.ffmpeg_version);
            for e in &r.working {
                let _ = writeln!(out, "  {}", e.display_name());
            }
            out.push_str("\nListed by FFmpeg but failed its test:\n");
            for (e, why) in &r.failed {
                let _ = writeln!(out, "  {}: {}", e.display_name(), why);
            }
            let _ = writeln!(
                out,
                "\nAudio: opus {}, flac {}",
                if r.audio.opus { "yes" } else { "no" },
                if r.audio.flac { "yes" } else { "no" }
            );
            out
        }
    }
}

fn scenes(scenes: &[Scene]) -> String {
    let mut out = format!(
        "{} scenes, {} sources\n",
        scenes.len(),
        scenes.iter().map(|s| s.items.len()).sum::<usize>()
    );
    for (i, scene) in scenes.iter().enumerate() {
        let _ = writeln!(out, "  scene {}: {} sources", i + 1, scene.items.len());
    }
    out
}

/// GPU scheduling (HAGS, driver, adapters, priorities, NVENC sessions) plus which capture path
/// Ferrous is using. Read-only: nothing here changes scheduling, priority or capture settings.
fn gpu() -> String {
    let diag = ferrous_sysmon::gpu::GpuDiagnostics::collect();
    let mut out = diag.report();
    let _ = writeln!(out);
    let _ = writeln!(out, "Capture path");
    let _ = writeln!(
        out,
        "  GPU capture switch: {}",
        if ferrous_capture::gpu_capture() {
            "on (captures may hand the compositor shared GPU textures)"
        } else {
            "off (captures make CPU frames)"
        }
    );
    let _ = writeln!(
        out,
        "  Per source: GPU-resident where the compositor can open the capture's shared texture; \
         otherwise CPU readback (a source on a different adapter than the compositor always \
         falls back)."
    );
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read as _;

    #[test]
    fn secrets_are_redacted_but_keyframes_are_not() {
        let mut v = serde_json::json!({
            "stream": { "key": "abc", "keyframe_interval_secs": 2 },
            "link": { "pin": "1234" },
            "remote": { "password": "pw", "keys": "a\nb" },
            "name": "Gaming PC"
        });
        redact(&mut v);
        assert_eq!(v["stream"]["key"], "[redacted]");
        assert_eq!(
            v["stream"]["keyframe_interval_secs"], 2,
            "keyframe is not a secret"
        );
        assert_eq!(v["link"]["pin"], "[redacted]");
        assert_eq!(v["remote"]["password"], "[redacted]");
        assert_eq!(v["remote"]["keys"], "[redacted]");
        assert_eq!(v["name"], "Gaming PC");
    }

    #[test]
    fn a_bundle_has_a_summary_redacted_settings_and_no_secrets() {
        let path = std::env::temp_dir().join(format!(
            "ferrous-diagnostics-test-{}.zip",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&path);
        let settings = Settings::default();
        let inputs = Inputs {
            settings: &settings,
            probe: &ProbeState::Running,
            monitors: &[],
            scenes: &[],
            renderer: "CPU",
            fps: 60.0,
            lagged_frames: 0,
            recording: false,
            recording_path: None,
            streaming: false,
            ffmpeg: Path::new("ffmpeg.exe"),
        };
        save(&inputs, &path).expect("write bundle");
        let mut archive = zip::ZipArchive::new(std::fs::File::open(&path).expect("open bundle"))
            .expect("read bundle");
        let mut summary = String::new();
        archive
            .by_name("summary.txt")
            .expect("summary")
            .read_to_string(&mut summary)
            .expect("read summary");
        assert!(summary.contains(env!("CARGO_PKG_VERSION")) && summary.contains("CPU"));
        let mut settings = String::new();
        archive
            .by_name("settings.json")
            .expect("settings")
            .read_to_string(&mut settings)
            .expect("read settings");
        assert!(settings.contains("[redacted]"));
        assert!(!settings.contains("\"pin\": \"\"") && !settings.contains("\"key\": \"\""));
        let mut gpu = String::new();
        archive
            .by_name("gpu.txt")
            .expect("gpu section")
            .read_to_string(&mut gpu)
            .expect("read gpu section");
        assert!(
            gpu.starts_with("GPU\n")
                && gpu.contains("Capture path")
                && gpu.contains("GPU capture switch"),
            "unexpected GPU section:\n{gpu}"
        );
        drop(archive);
        let _ = std::fs::remove_file(&path);
    }
}
