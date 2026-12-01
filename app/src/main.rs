// egui 0.37 deprecates Id::new in favour of IdSalt; both work the same here.
#![allow(deprecated)]
// No console window in release builds on Windows.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod add_source;
mod app;
mod brand;
mod crash;
mod diagnostics;
mod docks;
mod filters_ui;
mod fx;
mod gore;
mod help;
mod history;
mod hotkeys;
mod job;
mod layout;
mod mixer;
mod obs_import;
mod obs_ui;
mod palette;
mod preflight;
mod presets_ui;
mod remote;
mod settings_ui;
mod setup;
mod starter_sounds;
mod theme;
mod tiktok;
mod timer;
mod update;
mod vst3_ui;
mod webdock;
mod widgets;
mod wizard;

fn main() -> eframe::Result {
    // Helper mode: list one VST3 bundle's effects as JSON and exit. The app
    // scans plugins this way so a plugin that crashes on load can't take
    // Ferrous down with it.
    let args: Vec<String> = std::env::args().collect();
    if args.len() == 3 && args[1] == "--scan-vst3" {
        match ferrous_vst3::scan(std::path::Path::new(&args[2])) {
            Ok(classes) => println!("{}", serde_json::to_string(&classes).unwrap_or_default()),
            Err(e) => {
                eprintln!("{e:#}");
                std::process::exit(2);
            }
        }
        std::process::exit(0);
    }
    init_logging();
    // Before anything spawns a helper: every child (FFmpeg, obs-host, the browser, the VST3 scanner)
    // joins this job and is ended by Windows when Ferrous exits, a crash included. The browser docks
    // add their own job on top; job objects nest, and either one ending the process is enough.
    job::install_kill_on_exit();
    crash::install_panic_hook();
    #[cfg(windows)]
    crash::install_native_crash_log();

    // The render loop wakes to 60 fps deadlines and the audio thread sleeps 10 ms, both finer than
    // Windows's default ~15.6 ms timer tick. A 1 ms resolution for the lifetime of the process stops
    // those sleeps overshooting; it is released on the way out (and by Drop while a panic unwinds).
    let mut timer = timer::TimeResolution::acquire();

    let options = eframe::NativeOptions {
        viewport: eframe::egui::ViewportBuilder::default()
            .with_title("Ferrous Studio")
            .with_inner_size([1440.0, 860.0])
            .with_min_inner_size([960.0, 600.0])
            .with_app_id("ferrous")
            .with_icon(brand::window_icon()),
        // Remember window size/position, floating dock positions and sizes,
        // and side/bottom panel sizes between sessions.
        persist_window: true,
        wgpu_options: wgpu_options(),
        ..Default::default()
    };
    let result = eframe::run_native(
        "Ferrous Studio",
        options,
        Box::new(|cc| {
            theme::apply(&cc.egui_ctx);
            Ok(Box::new(app::FerrousApp::new(cc)))
        }),
    );
    timer.release();
    result
}

/// Above this size the active log is rotated to `ferrous-studio.previous.log`.
const LOG_LIMIT: u64 = 10 * 1024 * 1024;

fn init_logging() {
    let mut logger =
        env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info"));
    // Release builds on Windows have no console, so stderr goes nowhere: log to a file next to the
    // settings instead. `crash::rotate_log` keeps the previous session's log; `RotatingLog` caps the
    // active one so a long-running session can't fill the drive.
    if cfg!(all(windows, not(debug_assertions))) {
        if let Ok(log) = RotatingLog::open(crash::rotate_log()) {
            logger.target(env_logger::Target::Pipe(Box::new(log)));
        }
    }
    logger.init();
}

/// Appends to the active log and renames it to `ferrous-studio.previous.log` once it grows past
/// [`LOG_LIMIT`], then starts a fresh file. Rotation closes the handle before the rename (Windows
/// cannot rename an open file) and recreates it immediately, so a log call only ever waits for a
/// close, a rename and a create, never for a large copy. If either step fails the writer is left
/// with no file and drops further lines rather than panicking inside the logger.
struct RotatingLog {
    path: std::path::PathBuf,
    previous: std::path::PathBuf,
    file: Option<std::fs::File>,
    written: u64,
    limit: u64,
}

impl RotatingLog {
    fn open(path: std::path::PathBuf) -> std::io::Result<Self> {
        Self::open_with_limit(path, LOG_LIMIT)
    }

    fn open_with_limit(path: std::path::PathBuf, limit: u64) -> std::io::Result<Self> {
        let file = std::fs::File::create(&path)?;
        Ok(Self {
            previous: path.with_extension("previous.log"),
            path,
            file: Some(file),
            written: 0,
            limit,
        })
    }

    fn rotate(&mut self) {
        self.file = None;
        let _ = std::fs::rename(&self.path, &self.previous);
        self.file = std::fs::File::create(&self.path).ok();
        self.written = 0;
    }
}

impl std::io::Write for RotatingLog {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        // Rotate before the write when it would cross the limit, so one log line stays in one file.
        if self.written > 0 && self.written.saturating_add(buf.len() as u64) > self.limit {
            self.rotate();
        }
        let Some(file) = self.file.as_mut() else {
            // Rotation failed to reopen the file; never make logging take the app down with it.
            return Ok(buf.len());
        };
        let n = file.write(buf)?;
        self.written = self.written.saturating_add(n as u64);
        Ok(n)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        match self.file.as_mut() {
            Some(file) => file.flush(),
            None => Ok(()),
        }
    }
}

/// The window draws with Direct3D 12 on Windows, like the compositor, instead of Vulkan (eframe's
/// first choice): one graphics API fewer sharing the GPU with the game, as OBS does. Vulkan stays as
/// the fallback, and `WGPU_BACKEND` still overrides.
fn wgpu_options() -> eframe::egui_wgpu::WgpuConfiguration {
    use eframe::egui_wgpu::{WgpuConfiguration, WgpuSetup};
    use eframe::wgpu;
    let mut config = WgpuConfiguration::default();
    if let WgpuSetup::CreateNew(create) = &mut config.wgpu_setup {
        // With *GPU preview* the compositor runs on this device too, and times its passes with these.
        let base = create.device_descriptor.clone();
        create.device_descriptor = std::sync::Arc::new(move |adapter: &wgpu::Adapter| {
            let mut d = base(adapter);
            if adapter.features().contains(wgpu::Features::TIMESTAMP_QUERY) {
                d.required_features |= wgpu::Features::TIMESTAMP_QUERY;
            }
            d
        });
    }
    if cfg!(windows) && std::env::var_os("WGPU_BACKEND").is_none() {
        if let WgpuSetup::CreateNew(create) = &mut config.wgpu_setup {
            create.native_adapter_selector = Some(std::sync::Arc::new(
                |adapters: &[wgpu::Adapter], surface: Option<&wgpu::Surface<'_>>| {
                    let usable =
                        |a: &&wgpu::Adapter| surface.is_none_or(|s| a.is_surface_supported(s));
                    let rank = |a: &&wgpu::Adapter| {
                        let info = a.get_info();
                        let gpu = match info.device_type {
                            wgpu::DeviceType::DiscreteGpu => 0,
                            wgpu::DeviceType::IntegratedGpu => 1,
                            wgpu::DeviceType::VirtualGpu | wgpu::DeviceType::Other => 2,
                            wgpu::DeviceType::Cpu => 3,
                        };
                        let api = match info.backend {
                            wgpu::Backend::Dx12 => 0,
                            wgpu::Backend::Vulkan => 1,
                            _ => 2,
                        };
                        (gpu, api)
                    };
                    let pick = adapters
                        .iter()
                        .filter(usable)
                        .min_by_key(rank)
                        .cloned()
                        .ok_or_else(|| "no graphics adapter can draw to this window".to_string())?;
                    log::info!(
                        "window drawn with {:?} on {}",
                        pick.get_info().backend,
                        pick.get_info().name
                    );
                    Ok(pick)
                },
            ));
        }
    }
    config
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write as _;

    #[test]
    fn log_rotates_past_the_limit() {
        let dir = std::env::temp_dir().join(format!("ferrous-log-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("ferrous-studio.log");
        let mut log = RotatingLog::open_with_limit(path.clone(), 32).unwrap();
        log.write_all(&[b'x'; 20]).unwrap();
        log.write_all(&[b'y'; 20]).unwrap();

        assert_eq!(
            std::fs::read(&path).unwrap(),
            vec![b'y'; 20],
            "the active log restarts after a rotation"
        );
        assert_eq!(
            std::fs::read(dir.join("ferrous-studio.previous.log")).unwrap(),
            vec![b'x'; 20],
            "the rotated file keeps the earlier lines"
        );
        assert!(!dir.join("ferrous-studio.log.tmp").exists());

        let _ = std::fs::remove_dir_all(&dir);
    }
}
