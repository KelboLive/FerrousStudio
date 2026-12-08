// egui 0.37 deprecates Id::new in favour of IdSalt; both work the same here.
#![allow(deprecated)]
// No console window in release builds on Windows.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod add_source;
mod app;
mod brand;
mod canvas_drag;
mod canvas_handles;
mod clipboard_image;
mod crash;
mod diagnostics;
mod docks;
mod eric;
mod filters_ui;
mod fonts;
mod gpu_probe;
mod help;
mod helper;
mod history;
mod hotkeys;
mod icons;
mod layout;
mod mixer;
mod obs_import;
mod obs_ui;
mod onboarding;
mod palette;
mod preflight;
mod presets;
mod presets_ui;
mod remote;
mod report;
mod settings_diff;
mod settings_ui;
mod setup;
mod starter_sounds;
mod startup;
mod theme;
mod tiktok;
#[cfg(windows)]
mod tray;
mod update;
mod vst3_ui;
mod webdock;
mod widgets;
mod wizard;

fn main() -> eframe::Result {
    crate::startup::init();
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
    {
        let mut logger =
            env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info"));
        // Release builds on Windows have no console, so stderr goes nowhere:
        // log to a file next to the settings instead (replaced each launch).
        // The previous session's log is kept as ferrous-studio.previous.log.
        if cfg!(all(windows, not(debug_assertions))) {
            if let Ok(file) = std::fs::File::create(crash::rotate_log()) {
                logger.target(env_logger::Target::Pipe(Box::new(file)));
            }
        }
        logger.init();
    }
    crash::install_panic_hook();
    #[cfg(windows)]
    crash::install_native_crash_log();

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
    eframe::run_native(
        "Ferrous Studio",
        options,
        Box::new(|cc| {
            crate::startup::window_shown();
            theme::apply(&cc.egui_ctx);
            let app = app::FerrousApp::new(cc);
            // The tray owns the notification icon and drains its callback in `App::logic`, which
            // eframe also runs while the window is hidden (see `tray.rs`).
            #[cfg(windows)]
            let app = tray::ShellApp::new(cc, app);
            Ok(Box::new(app))
        }),
    )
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
            let timestamps = wgpu::Features::TIMESTAMP_QUERY
                | wgpu::Features::TIMESTAMP_QUERY_INSIDE_ENCODERS
                | wgpu::Features::TIMESTAMP_QUERY_INSIDE_PASSES;
            if adapter.features().contains(wgpu::Features::TIMESTAMP_QUERY) {
                d.required_features |= wgpu::Features::TIMESTAMP_QUERY;
                // The UI-pass probe (gpu_probe.rs) writes its start marker on the encoder and its
                // end marker inside the pass; ask for those when the adapter has them.
                d.required_features |= adapter.features() & timestamps;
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
