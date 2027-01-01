//! Main entry point: app startup and window creation.
//!
//! This is the main entry point: it creates the window, initializes the
//! engine, and starts the render loop. Agents working on app startup
//! should read this first.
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
mod covered;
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
mod icon_table;
mod icons;
mod job;
mod kit;
mod layout;
mod mixer;
mod obs_import;
mod obs_ui;
mod palette;
mod preflight;
mod presets;
mod presets_ui;
mod quips;
mod rehearsal;
mod remote;
mod report;
mod settings_diff;
mod settings_ui;
mod setup;
mod sheet;
mod starter_sounds;
mod starter_stingers;
mod startup;
mod theme;
mod tiktok;
mod titlebar;
#[cfg(windows)]
mod tray;
mod update;
mod vst3_ui;
mod webdock;
mod widgets;
mod wizard;

use eframe::egui;

fn main() -> eframe::Result {
    crate::startup::init();
    // rustls needs one crypto provider for the whole process. ureq (the update check and the bench
    // ingest) reads the process default and panics when there is none, and the TikTok LIVE
    // WebSocket goes through rustls's legacy builder, which reads it too. Install ring — the
    // provider the rest of the tree already compiles — so every path finds it. Ignoring the error
    // is fine: a provider installed earlier would win, and there is none today.
    let _ = rustls::crypto::ring::default_provider().install_default();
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
    // Tries every graphics card's own encoder and opens the report. For people helping to test AMD and
    // Intel cards; the app itself doesn't start. Built only with the `check-encoders` feature, so the
    // shipped exe does not carry the Media Foundation encoder stack.
    #[cfg(all(windows, feature = "check-encoders"))]
    if args.get(1).is_some_and(|a| a == "--check-encoders") {
        let folder = ferrous_core::paths::config_dir().join("encoder-check");
        let _ = std::fs::create_dir_all(&folder);
        let report = folder.join("report.txt");
        let text = ferrous_mf_encode::check::run(&folder);
        let _ = std::fs::write(&report, text.replace('\n', "\r\n"));
        let _ = std::process::Command::new("notepad").arg(&report).spawn();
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
    // Before anything spawns a helper: every child (FFmpeg, obs-host, the browser, the VST3
    // scanner) joins this job and is ended by Windows when Ferrous exits, a crash included. A
    // browser dock adds its own job on top; job objects nest, and either one ending the process
    // is enough.
    job::install_kill_on_exit();
    crash::install_panic_hook();
    #[cfg(windows)]
    crash::install_native_crash_log();

    // The window's sizes below are **points**; the display's usable area is not. Clamp both the
    // default and the minimum to the work area (the desktop minus the taskbar and any docked
    // appbars), so the status bar is never under the taskbar and a 150 % display cannot force a
    // minimum larger than the screen (960 × 600 pt is 1440 × 900 px at 150 %).
    let work_area = work_area_points();
    let floor = clamp_size(egui::vec2(960.0, 600.0), work_area);
    let inner = clamp_size(egui::vec2(1440.0, 860.0), work_area).max(floor);

    let options = eframe::NativeOptions {
        viewport: eframe::egui::ViewportBuilder::default()
            .with_title("Ferrous Studio")
            .with_inner_size([inner.x, inner.y])
            .with_min_inner_size([floor.x, floor.y])
            .with_app_id("ferrous")
            .with_decorations(!titlebar::wanted())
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
        Box::new(move |cc| {
            crate::startup::window_shown();
            #[cfg(windows)]
            titlebar::win::install(cc);
            theme::apply(&cc.egui_ctx);
            let app = app::FerrousApp::new(cc, work_area, floor);
            // The tray owns the notification icon and drains its callback in `App::logic`, which
            // eframe also runs while the window is hidden (see `tray.rs`).
            #[cfg(windows)]
            let app = tray::ShellApp::new(cc, app);
            Ok(Box::new(app))
        }),
    )
}

/// The primary monitor's work area in egui points: the desktop minus the taskbar and any docked
/// appbar. Read once at startup, from `MonitorFromPoint(0, 0)` (the primary, before a window
/// exists) → `GetMonitorInfoW`'s `rcWork` (physical pixels; `rcMonitor` would include the taskbar)
/// → divided by the primary's effective DPI (`GetDpiForSystem`, the value winit derives the window's
/// scale factor from at creation). `None` leaves the sizes alone (a non-Windows build, or a
/// session with no monitor).
pub(crate) fn work_area_points() -> Option<egui::Vec2> {
    #[cfg(windows)]
    {
        use windows::Win32::Foundation::POINT;
        use windows::Win32::Graphics::Gdi::{
            GetMonitorInfoW, MonitorFromPoint, MONITORINFO, MONITOR_DEFAULTTOPRIMARY,
        };
        use windows::Win32::UI::HiDpi::GetDpiForSystem;

        // SAFETY: the two calls take plain out-parameters; `info.cbSize` is set as the API
        // requires, and failure is reported rather than used.
        unsafe {
            let monitor = MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY);
            let mut info = MONITORINFO {
                cbSize: std::mem::size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            if !GetMonitorInfoW(monitor, &mut info).as_bool() {
                return None;
            }
            let dpi = GetDpiForSystem().max(96) as f32;
            let work = info.rcWork;
            let px = egui::vec2(
                (work.right - work.left) as f32,
                (work.bottom - work.top) as f32,
            );
            Some(px * (96.0 / dpi))
        }
    }
    #[cfg(not(windows))]
    {
        None
    }
}

/// `size` limited per axis to `area` (never enlarged). `None` leaves it alone.
pub(crate) fn clamp_size(size: egui::Vec2, area: Option<egui::Vec2>) -> egui::Vec2 {
    match area {
        Some(area) => egui::vec2(size.x.min(area.x), size.y.min(area.y)),
        None => size,
    }
}

/// `size` scaled **down** (never up) to fit `area`, preserving its aspect: for secondary windows
/// whose shape is part of their design (the projector's 16:9, Add Source's fixed frame).
pub(crate) fn fit_to_area(size: egui::Vec2, area: Option<egui::Vec2>) -> egui::Vec2 {
    let Some(area) = area else { return size };
    if !area.x.is_finite() || !area.y.is_finite() || area.x <= 0.0 || area.y <= 0.0 {
        return size;
    }
    let scale = (area.x / size.x).min(area.y / size.y).min(1.0);
    size * scale
}

/// Whether this machine has at least one DX12 adapter wgpu can enumerate.
///
/// Used once, before eframe creates the real instance, to decide whether it is safe to restrict
/// the backend list to DX12. A machine with no DX12 adapter falls back to wgpu's full set, so the
/// Vulkan/GL path still works. The probe initialises only the DX12 backend, so it does not pay for
/// the Vulkan instance this restriction exists to avoid. Any failure (a driver panic, no runtime)
/// answers `false`, i.e. the safe full-set fallback.
fn dx12_adapter_available() -> bool {
    use eframe::wgpu;
    use std::panic::{catch_unwind, AssertUnwindSafe};
    catch_unwind(AssertUnwindSafe(|| {
        let mut descriptor = wgpu::InstanceDescriptor::new_without_display_handle();
        descriptor.backends = wgpu::Backends::DX12;
        let instance = wgpu::Instance::new(descriptor);
        let Ok(runtime) = tokio::runtime::Builder::new_current_thread().build() else {
            return false;
        };
        !runtime
            .block_on(instance.enumerate_adapters(wgpu::Backends::DX12))
            .is_empty()
    }))
    .unwrap_or(false)
}

/// Anchor preview repaints to the root window's presents, including those that skip the UI pass.
fn after_window_present(viewport: eframe::egui::ViewportId, _queue: &eframe::wgpu::Queue) {
    if viewport == eframe::egui::ViewportId::ROOT {
        app::note_window_present();
    }
    // SAFETY: only used to reach the raw queue, which is a counted reference.
    #[cfg(windows)]
    if let Some(hal) = unsafe { _queue.as_hal::<eframe::wgpu::hal::api::Dx12>() } {
        ferrous_render::settle::after(hal.as_raw());
    }
}

/// The window draws with Direct3D 12 on Windows, like the compositor, instead of Vulkan (eframe's
/// first choice): one graphics API fewer sharing the GPU with the game, as OBS does. Vulkan stays as
/// the fallback, and `WGPU_BACKEND` still overrides.
///
/// This is a **preference, not a pin**: `WGPU_BACKEND` also selects the instance's backend list
/// (`WgpuSetupCreateNew::without_display_handle`), and when it is set the selector below is not
/// installed at all, so wgpu's own choice wins. The backend actually picked is logged by the
/// selector ("window drawn with").
fn wgpu_options() -> eframe::egui_wgpu::WgpuConfiguration {
    use eframe::egui_wgpu::{WgpuConfiguration, WgpuSetup};
    use eframe::wgpu;
    let mut config = WgpuConfiguration::default();
    // The present path. eframe's default surface is `HIGH_THROUGHPUT`: `AutoVsync` at a frame
    // latency of 2 (egui-wgpu 0.37 `SurfaceConfig`). On DX12 that resolves to `Fifo` — DXGI
    // `FLIP_DISCARD`, `Present(1, …)` — a 3-buffer flip chain, and wgpu waits on DXGI's frame
    // latency object before each acquire. None of that appears in the `ui` timestamp pair (the
    // pair brackets the egui pass; the acquire wait and the present are outside it), and eframe
    // subtracts the measured wait from its frame time without reporting it, so record what was
    // asked for once, at launch, next to the backend line.
    log::info!(
        "window surface: present mode {:?}, frame latency {:?} (AutoVsync resolves per backend; DX12 = Fifo/vsync, queue depth latency+1)",
        config.surface.present_mode,
        config.surface.desired_maximum_frame_latency
    );
    eframe::egui_wgpu::winit::set_after_present(after_window_present);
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
            // Startup audit: eframe's default backend list includes Vulkan and DX12, and wgpu
            // initialised both (the launch log printed a Vulkan adapter before the DX12 pick).
            // This product only uses DX12 on Windows, so restrict the instance to it. If the probe
            // cannot find a DX12 adapter, keep the default full set: a machine without DX12 still
            // gets Vulkan (or GL) instead of no renderer. `WGPU_BACKEND` overrides both, as before.
            if dx12_adapter_available() {
                create.instance_descriptor.backends = wgpu::Backends::DX12;
            } else {
                log::warn!(
                    "no DX12 adapter found; leaving wgpu's full backend set (Vulkan/GL fallback)"
                );
            }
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
    use egui::{vec2, Vec2};

    /// 1280 × 800 at 150 % is 853 × 533 pt of screen, minus a 32 pt taskbar: 853 × 501 of work area.
    const SMALL_WORK_AREA: Vec2 = vec2(853.0, 501.0);

    /// The point floor is `min(960 × 600, work area)`: on a 150 % 1280 × 800 display it is the work
    /// area, never larger than it; on a normal display it stays the design minimum.
    #[test]
    fn the_window_floor_never_exceeds_the_work_area() {
        let design = vec2(960.0, 600.0);
        assert_eq!(clamp_size(design, Some(SMALL_WORK_AREA)), SMALL_WORK_AREA);
        assert_eq!(clamp_size(design, Some(vec2(1920.0, 1040.0))), design);
        assert_eq!(
            clamp_size(design, None),
            design,
            "nothing known, nothing clamped"
        );
        // Per axis, not scaled: a narrow but tall area only narrows the floor.
        assert_eq!(
            clamp_size(design, Some(vec2(853.0, 900.0))),
            vec2(853.0, 600.0)
        );
    }

    /// The window opens at the default clamped to the work area (never at the full monitor, so the
    /// status bar is not under the taskbar), and never below the floor.
    #[test]
    fn the_default_window_fits_the_work_area_and_keeps_the_floor() {
        for area in [SMALL_WORK_AREA, vec2(1024.0, 608.0), vec2(1920.0, 1040.0)] {
            let floor = clamp_size(vec2(960.0, 600.0), Some(area));
            let inner = clamp_size(vec2(1440.0, 860.0), Some(area)).max(floor);
            assert!(inner.x <= area.x + 0.01 && inner.y <= area.y + 0.01);
            assert!(inner.x + 0.01 >= floor.x && inner.y + 0.01 >= floor.y);
        }
        // A wide display still gets the designed 1440 × 860.
        let floor = clamp_size(vec2(960.0, 600.0), Some(vec2(1920.0, 1040.0)));
        assert_eq!(
            clamp_size(vec2(1440.0, 860.0), Some(vec2(1920.0, 1040.0))).max(floor),
            vec2(1440.0, 860.0)
        );
    }

    /// The projector (16:9) and Add Source (780 × 470) shrink to the work area keeping their shape,
    /// and are never enlarged. At 150 % on 1280 × 800 the projector must lose its 1440 px width even
    /// though its 960 pt fits a 853 pt area only after scaling.
    #[test]
    fn fixed_secondary_windows_shrink_to_the_work_area() {
        let projector = fit_to_area(vec2(960.0, 540.0), Some(SMALL_WORK_AREA));
        assert!(projector.x <= SMALL_WORK_AREA.x + 0.01);
        assert!(projector.y <= SMALL_WORK_AREA.y + 0.01);
        assert!((projector.x / projector.y - 16.0 / 9.0).abs() < 0.01);
        assert!(projector.x < 960.0, "it had to scale down");

        // Add Source fits 1280 × 800 at 150 % as-is, and must stay that size.
        assert_eq!(
            fit_to_area(vec2(780.0, 470.0), Some(SMALL_WORK_AREA)),
            vec2(780.0, 470.0)
        );
        // With the UI zoom on top (150 % DPI × 1.25 = 682 × 400 pt) it must clamp, keeping shape.
        let zoomed = fit_to_area(vec2(780.0, 470.0), Some(vec2(682.0, 400.0)));
        assert!(zoomed.x <= 682.0 + 0.01 && zoomed.y <= 400.0 + 0.01);
        assert!((zoomed.x / zoomed.y - 780.0 / 470.0).abs() < 0.01);
        // Never enlarged, and a degenerate area is ignored.
        assert_eq!(
            fit_to_area(vec2(780.0, 470.0), Some(vec2(1920.0, 1040.0))),
            vec2(780.0, 470.0)
        );
        assert_eq!(
            fit_to_area(vec2(780.0, 470.0), Some(vec2(0.0, 0.0))),
            vec2(780.0, 470.0)
        );
        assert_eq!(fit_to_area(vec2(780.0, 470.0), None), vec2(780.0, 470.0));
    }
}
