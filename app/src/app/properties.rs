//! Properties: source properties and settings panel.
//!
//! This file implements the source properties panel: source settings,
//! transforms, and filters. Agents working on source properties should
//! read this first.
// Moved verbatim from app/mod.rs (APP-SPLIT-PLAN-2, commit 4).
use super::*;
use crate::icons::{self, Icon};
use crate::kit;

impl FerrousApp {
    pub(super) fn properties_dock(&mut self, ui: &mut egui::Ui) {
        if let Some(id) = self.selected {
            self.properties_contents(ui, id, PropsPart::Settings);
        }
    }

    /// A source's settings (the Properties dock and window) or its filters (the Filters window), as
    /// in OBS.
    pub(super) fn properties_contents(&mut self, ui: &mut egui::Ui, id: u64, part: PropsPart) {
        let info = self.engine.source_info(id);
        let mut refresh_monitors = false;
        let mut refresh_windows = false;
        let mut refresh_devices = false;
        let mut refresh_apps = false;
        let audio_apps = self.audio_apps.clone();
        let scene_names: Vec<String> = {
            let own = self.edit_scene().name.clone();
            self.scenes
                .scenes
                .iter()
                .map(|s| s.name.clone())
                .filter(|n| *n != own)
                .collect()
        };
        let clone_targets: Vec<(u64, String)> = self
            .clonable_items()
            .into_iter()
            .filter(|(i, _)| *i != id)
            .collect();
        let video_devices = self.video_devices.clone();
        let dshow_audio = self.dshow_audio_devices.clone();
        let monitors = self.monitors.clone();
        let windows = self.windows.clone();
        let live_chain = self.engine.mixer().channel(&format!("source-{id}"));
        let media_state = self.engine.media_state(id);
        let media_action = std::cell::Cell::new(None::<ferrous_capture::MediaControl>);
        let scene_name = self.edit_scene().name.clone();
        let Some(item) = self.item_mut(id) else {
            return;
        };
        let dxgi = matches!(item.source, SourceConfig::DxgiDisplayCapture { .. });
        let scene = scene_name;
        let mut open_filters = false;
        let mut open_transform = false;
        let mut enable_browser_gpu_collection = false;
        ui.scope(|ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 7.0;
            if part == PropsPart::Settings {
                // Which source this is, before anything about it.
                kit::card(ui, |ui| {
                    let (r, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 38.0), Sense::hover());
                    let (icon, hue) = sources::source_look(&item.source);
                    let tile = Rect::from_center_size(egui::pos2(r.left() + 17.0, r.center().y), Vec2::splat(34.0));
                    icons::tile(ui.painter(), tile, icon, hue);
                    let (x, w) = (tile.right() + 12.0, r.right() - tile.right() - 12.0);
                    kit::one_line(ui.painter(), egui::pos2(x, r.center().y - 9.0), &item.name, theme::font_display(theme::TYPE_TITLE), theme::text(), w);
                    let what = format!("{}, in the scene {scene}", item.source.kind_label());
                    kit::one_line(ui.painter(), egui::pos2(x, r.center().y + 10.0), &what, theme::font_ui(theme::TYPE_SECONDARY), theme::muted(), w);
                });
            }
            if let Some((_, Some(err))) = &info {
                kit::trouble(ui, err);
            }
            if part != PropsPart::Filters {
                match &mut item.source {
                    SourceConfig::DisplayCapture { monitor_index, capture_cursor, max_fps, .. }
                    | SourceConfig::DxgiDisplayCapture { monitor_index, capture_cursor, max_fps, .. } => {
                        let text = monitors
                            .get(*monitor_index)
                            .map(|m| format!("{} ({} \u{d7} {})", m.name, m.width, m.height))
                            .unwrap_or_else(|| format!("Display {}", *monitor_index + 1));
                        kit::label(ui, "Display", "");
                        refresh_monitors = kit::dropdown_refresh(ui, "monitor", &text, |ui| {
                            for m in &monitors {
                                ui.selectable_value(monitor_index, m.index, format!("{} ({} \u{d7} {})", m.name, m.width, m.height));
                            }
                        });
                        kit::card(ui, |ui| {
                            kit::switch(ui, capture_cursor, "Capture cursor");
                            capture_limit_ui(ui, max_fps, if dxgi { 60 } else { 240 });
                        });
                    }
                    SourceConfig::WindowCapture { title_contains, capture_cursor, max_fps, .. } => {
                        kit::label(ui, "Window", "");
                        let chosen = if title_contains.is_empty() { "Select a window" } else { title_contains.as_str() }.to_owned();
                        refresh_windows = kit::dropdown_refresh(ui, "window", &chosen, |ui| {
                            for w in &windows {
                                let label = if w.process.is_empty() { w.title.clone() } else { format!("{}: {}", w.process, w.title) };
                                ui.selectable_value(title_contains, w.title.clone(), label);
                            }
                        });
                        kit::label(ui, "Or any window whose title contains", "");
                        kit::field(ui, egui::TextEdit::singleline(title_contains));
                        kit::card(ui, |ui| {
                            kit::switch(ui, capture_cursor, "Capture cursor");
                            capture_limit_ui(ui, max_fps, 240);
                        });
                    }
                    SourceConfig::GameCapture { program, capture_cursor, capture_audio, max_fps } => {
                        kit::label(ui, "Game", "");
                        let chosen = if program.is_empty() { "Detect automatically" } else { program.as_str() }.to_owned();
                        refresh_windows = kit::dropdown_refresh(ui, "game_program", &chosen, |ui| {
                            ui.selectable_value(program, String::new(), "Detect automatically");
                            let mut seen = std::collections::BTreeSet::new();
                            for w in &windows {
                                if !w.process.is_empty() && seen.insert(w.process.clone()) {
                                    ui.selectable_value(program, w.process.clone(), &w.process);
                                }
                            }
                        });
                        kit::note(ui, "Automatic follows the full-screen or borderless game in front, and picks it up again when it restarts. Nothing is put inside the game, so anti-cheat is fine with it.");
                        kit::card(ui, |ui| {
                            kit::switch(ui, capture_cursor, "Capture cursor");
                            kit::switch(ui, capture_audio, "Capture the game's audio").on_hover_text("Records only the detected game's sound (and programs it starts), into its own mixer channel, so it follows the game and leaves out Discord, music and the like. If Desktop audio is on too, you will hear the game twice: turn one off.");
                            capture_limit_ui(ui, max_fps, 240);
                        });
                    }
                    SourceConfig::Image { path } => {
                        if let Some(p) = file_row(ui, "Picture", &path.display().to_string(), || rfd::FileDialog::new().add_filter("Images", &["png", "jpg", "jpeg", "bmp", "gif", "webp"]).pick_file()) {
                            *path = p;
                        }
                    }
                    SourceConfig::Color { bgra, width, height } => {
                        color_row(ui, "Color", bgra);
                        kit::size(ui, width, height, (7680, 4320));
                    }
                    SourceConfig::VideoDevice { device, resolution, fps, audio_device, .. } => {
                        kit::label(ui, "Device", "");
                        let chosen = if device.is_empty() { "Select a device" } else { device.as_str() }.to_owned();
                        refresh_devices = kit::dropdown_refresh(ui, "vdev", &chosen, |ui| {
                            for d in &video_devices {
                                ui.selectable_value(device, d.clone(), d);
                            }
                        });
                        kit::pair(
                            ui,
                            |ui| {
                                kit::label(ui, "Resolution", "");
                                let shown = resolution.map_or("Automatic".to_owned(), |[w, h]| format!("{w} \u{d7} {h}"));
                                kit::dropdown(ui, "vres", &shown, |ui| {
                                    ui.selectable_value(resolution, None, "Automatic");
                                    for (w, h) in [(3840, 2160), (2560, 1440), (1920, 1080), (1280, 720), (640, 480)] {
                                        ui.selectable_value(resolution, Some([w, h]), format!("{w} \u{d7} {h}"));
                                    }
                                });
                            },
                            |ui| {
                                kit::label(ui, "Frame rate", "");
                                let shown = fps.map_or("Automatic".to_owned(), |f| format!("{f} fps"));
                                kit::dropdown(ui, "vfps", &shown, |ui| {
                                    ui.selectable_value(fps, None, "Automatic");
                                    for f in [120, 60, 50, 30, 25] {
                                        ui.selectable_value(fps, Some(f), format!("{f} fps"));
                                    }
                                });
                            },
                        );
                        // Sizes and rates the lists don't have can still be typed.
                        egui::CollapsingHeader::new("Another size or rate").id_salt("vcustom").show(ui, |ui| {
                            let [mut w, mut h] = resolution.unwrap_or([1920, 1080]);
                            let was = (w, h);
                            kit::size(ui, &mut w, &mut h, (7680, 4320));
                            if (w, h) != was {
                                *resolution = Some([w, h]);
                            }
                            kit::label(ui, "Frame rate", "");
                            let mut f = fps.unwrap_or(30);
                            if kit::number(ui, &mut f, 1..=240, "fps").changed() {
                                *fps = Some(f);
                            }
                        });
                        kit::label(ui, "Sound from this device", "");
                        let shown = audio_device.clone().unwrap_or_else(|| "No device audio".into());
                        kit::dropdown(ui, "adev", &shown, |ui| {
                            ui.selectable_value(audio_device, None, "No device audio");
                            for d in &dshow_audio {
                                ui.selectable_value(audio_device, Some(d.clone()), d);
                            }
                        });
                    }
                    SourceConfig::Text { text, from_file, font, size, bgra, outline, background, align, wrap_width } => {
                        match from_file {
                            Some(p) => {
                                let shown = p.display().to_string();
                                if let Some(new) = file_row(ui, "Text from this file", &shown, || rfd::FileDialog::new().add_filter("Text", &["txt"]).pick_file()) {
                                    *p = new;
                                }
                            }
                            None => {
                                kit::label(ui, "Text", "");
                                kit::field(ui, egui::TextEdit::multiline(text).desired_rows(3));
                            }
                        }
                        let mut use_file = from_file.is_some();
                        if kit::switch(ui, &mut use_file, "Read from file").changed() {
                            *from_file = if use_file { rfd::FileDialog::new().add_filter("Text", &["txt"]).pick_file() } else { None };
                        }
                        let shown = if font.trim().is_empty() { "Default (Segoe UI)".to_owned() } else { font.clone() };
                        if let Some(p) = file_row(ui, "Font", &shown, || rfd::FileDialog::new().add_filter("Fonts", &["ttf", "otf", "ttc"]).pick_file()) {
                            *font = p.display().to_string();
                        }
                        kit::pair(
                            ui,
                            |ui| {
                                kit::label(ui, "Size", "");
                                kit::number(ui, size, 4.0..=512.0, "px");
                            },
                            |ui| {
                                kit::label(ui, "Wrap at (0 is off)", "");
                                kit::number(ui, wrap_width, 0..=7680, "px");
                            },
                        );
                        kit::label(ui, "Align", "");
                        ui.horizontal(|ui| {
                            for (a, l) in [(TextAlign::Left, "Left"), (TextAlign::Center, "Center"), (TextAlign::Right, "Right")] {
                                ui.selectable_value(align, a, l);
                            }
                        });
                        kit::card(ui, |ui| {
                            color_row(ui, "Color", bgra);
                            color_row(ui, "Background", background);
                            color_row(ui, "Outline", &mut outline.0);
                            kit::slider(ui, "Outline width", &mut outline.1, 0..=32, kit::Unit::of(" px"), Some(0));
                        });
                    }
                    SourceConfig::Clock { mode, duration_secs, use_24h, font, size, bgra, outline, background, align, wrap_width } => {
                        kit::label(ui, "Shows", "");
                        ui.horizontal(|ui| {
                            ui.selectable_value(mode, ferrous_core::ClockMode::Clock, "Clock");
                            ui.selectable_value(mode, ferrous_core::ClockMode::Countdown, "Countdown");
                            ui.selectable_value(mode, ferrous_core::ClockMode::Stopwatch, "Stopwatch");
                        });
                        if *mode == ferrous_core::ClockMode::Countdown {
                            kit::label(ui, "Countdown length (seconds)", "");
                            kit::number(ui, duration_secs, 1..=86400, "s");
                        }
                        if *mode == ferrous_core::ClockMode::Clock {
                            kit::switch(ui, use_24h, "24-hour time");
                        }
                        let shown = if font.trim().is_empty() { "Default (Segoe UI)".to_owned() } else { font.clone() };
                        if let Some(p) = file_row(ui, "Font", &shown, || rfd::FileDialog::new().add_filter("Fonts", &["ttf", "otf", "ttc"]).pick_file()) {
                            *font = p.display().to_string();
                        }
                        kit::pair(
                            ui,
                            |ui| {
                                kit::label(ui, "Size", "");
                                kit::number(ui, size, 4.0..=512.0, "px");
                            },
                            |ui| {
                                kit::label(ui, "Wrap at (0 is off)", "");
                                kit::number(ui, wrap_width, 0..=7680, "px");
                            },
                        );
                        kit::label(ui, "Align", "");
                        ui.horizontal(|ui| {
                            for (a, l) in [(TextAlign::Left, "Left"), (TextAlign::Center, "Center"), (TextAlign::Right, "Right")] {
                                ui.selectable_value(align, a, l);
                            }
                        });
                        kit::card(ui, |ui| {
                            color_row(ui, "Color", bgra);
                            color_row(ui, "Background", background);
                            color_row(ui, "Outline", &mut outline.0);
                            kit::slider(ui, "Outline width", &mut outline.1, 0..=32, kit::Unit::of(" px"), Some(0));
                        });
                    }
                    SourceConfig::LinkReceiver { sender, pin } => {
                        let found = ferrous_link::discovered();
                        kit::label(ui, "Sending PC", "");
                        let shown = if sender.is_empty() { "Select a sender" } else { sender.as_str() }.to_owned();
                        kit::dropdown(ui, "linksrc", &shown, |ui| {
                            for a in &found {
                                let pc = if a.computer.is_empty() { String::new() } else { format!(" on {}", a.computer) };
                                let label = format!("{}{pc} ({} \u{d7} {}{})", a.name.trim(), a.width, a.height, if a.encrypted { ", needs a PIN" } else { "" });
                                ui.selectable_value(sender, a.name.trim().to_string(), label);
                            }
                            if found.is_empty() {
                                ui.set_max_width(320.0);
                                kit::note(ui, "No senders found yet. If yours never shows up, allow Ferrous Studio through Windows Firewall on both PCs (for Private networks), and make sure Windows sees your network as Private. Senders announce themselves on UDP port 47777.");
                            }
                        });
                        kit::pair(
                            ui,
                            |ui| {
                                kit::label(ui, "Or its address", "");
                                kit::field(ui, egui::TextEdit::singleline(sender).hint_text("192.168.1.20:47778"));
                            },
                            |ui| {
                                kit::label(ui, "PIN", "");
                                kit::field(ui, egui::TextEdit::singleline(pin).password(true));
                            },
                        );
                        if let Some(st) = ferrous_link::receiver::stats_for(sender) {
                            use std::sync::atomic::Ordering::Relaxed;
                            if st.connected.load(Relaxed) {
                                kit::card(ui, |ui| {
                                    kit::heading(ui, Icon::Check, theme::ok(), &format!("Connected to {}", st.sender_name.lock()), |_| {});
                                    kit::note(ui, &format!(
                                        "{} fps, {:.1} Mbps, about {} ms behind ({}, {} ms there and back)",
                                        st.fps.load(Relaxed), st.kbps.load(Relaxed) as f32 / 1000.0, st.latency_ms.load(Relaxed), st.codec.lock(), st.rtt_ms.load(Relaxed)
                                    ));
                                });
                            } else if let Some(e) = st.error.lock().clone() {
                                kit::trouble(ui, &e);
                            }
                        }
                        ui.ctx().request_repaint_after(std::time::Duration::from_millis(500));
                    }
                    SourceConfig::ObsPlugin { type_id, settings, .. } => crate::obs_ui::properties(ui, id, type_id, settings),
                    SourceConfig::Plugin { plugin, settings } => {
                        kit::label(ui, plugin.as_str(), "");
                        kit::field(ui, egui::TextEdit::multiline(settings).desired_rows(3).hint_text("{ } settings JSON"));
                    }
                    SourceConfig::Clone { source } => {
                        let shown = clone_targets.iter().find(|(i, _)| i == source).map(|(_, n)| n.clone());
                        kit::label(ui, "Copy of", "");
                        kit::dropdown(ui, "clone_of", shown.as_deref().unwrap_or("Original missing"), |ui| {
                            for (i, n) in &clone_targets {
                                ui.selectable_value(source, *i, n);
                            }
                        });
                        if shown.is_none() {
                            kit::trouble(ui, "The original was removed. Pick another source.");
                        }
                        kit::note(ui, "Shows the original's live picture. Its filters aren't copied; this one has its own.");
                    }
                    SourceConfig::Scene { name } => {
                        kit::label(ui, "Scene", "");
                        let shown = name.clone();
                        kit::dropdown(ui, "nested", &shown, |ui| {
                            for n in &scene_names {
                                ui.selectable_value(name, n.clone(), n);
                            }
                        });
                    }
                    SourceConfig::Browser { url, width, height, fps, css, auto_size, gpu_path } => {
                        kit::label(ui, "Address", "");
                        kit::field(ui, egui::TextEdit::singleline(url).hint_text("https://"));
                        kit::size(ui, width, height, (3840, 2160));
                        kit::label(ui, "Frame rate", "");
                        kit::number(ui, fps, 1..=60, "fps");
                        kit::switch(ui, auto_size, "Match capture size to canvas");
                        kit::note(ui, "Reduces browser capture and decode work when this source is shown smaller than its page size. The page layout stays at the size above.");
                        kit::switch(ui, gpu_path, "GPU handoff (experimental)");
                        kit::note(ui, "Renders the page inside Ferrous and draws the picture straight from the graphics card, like OBS. Falls back to the normal path when the session can't host a webview. Needs a restart to take effect.");
                        if kit::secondary(ui, None, "Enable for fixed-size browser sources in this collection").clicked() {
                            enable_browser_gpu_collection = true;
                        }
                        kit::note(ui, "Enables the experimental GPU handoff on fixed-size browser sources in every scene. Auto-sized sources keep their current setting. Undo restores the collection.");
                        kit::label(ui, "Custom CSS", "");
                        kit::field(ui, egui::TextEdit::multiline(css).desired_rows(2).code_editor().hint_text("body { background: transparent; }"));
                        kit::note(ui, "Drawn by Microsoft Edge in the background, with a transparent page.");
                    }
                    SourceConfig::ApplicationAudio { process } => {
                        kit::label(ui, "App", "");
                        let shown = if process.is_empty() { "Select an app" } else { process.as_str() }.to_owned();
                        refresh_apps = kit::dropdown_refresh(ui, "app", &shown, |ui| {
                            for a in &audio_apps {
                                ui.selectable_value(process, a.clone(), a);
                            }
                        });
                        kit::note(ui, "Captures only this app's sound (Windows 10 2004 or later).");
                    }
                    SourceConfig::Media { input, looping, hw_decode } => {
                        kit::label(ui, "File or web address", "");
                        kit::field(ui, egui::TextEdit::singleline(input).hint_text("file path or URL"));
                        if kit::button(ui, Some(Icon::Folder), "Browse").clicked() {
                            if let Some(p) = rfd::FileDialog::new().pick_file() {
                                *input = p.display().to_string();
                            }
                        }
                        kit::card(ui, |ui| {
                            kit::switch(ui, looping, "Loop");
                            kit::switch(ui, hw_decode, "Hardware decoding");
                        });
                        if let Some(state) = media_state {
                            let fmt = |d: std::time::Duration| {
                                let s = d.as_secs();
                                if s >= 3600 {
                                    format!("{}:{:02}:{:02}", s / 3600, (s % 3600) / 60, s % 60)
                                } else {
                                    format!("{}:{:02}", s / 60, s % 60)
                                }
                            };
                            kit::card(ui, |ui| {
                                let total = state
                                    .duration
                                    .map(|d| format!(" / {}", fmt(d)))
                                    .unwrap_or_default();
                                kit::note(ui, &format!("{} {}{}", fmt(state.position), total, if state.paused { " (paused)" } else { "" }));
                                kit::pair(
                                    ui,
                                    |ui| {
                                        if kit::button(ui, None, if state.paused { "Resume" } else { "Pause" }).clicked() {
                                            media_action.set(Some(ferrous_capture::MediaControl::TogglePause));
                                        }
                                    },
                                    |ui| {
                                        if kit::button(ui, None, "Restart").clicked() {
                                            media_action.set(Some(ferrous_capture::MediaControl::Restart));
                                        }
                                    },
                                );
                                if let Some(duration) = state.duration {
                                    let mut seek = state.position.as_secs_f32();
                                    let resp = kit::slider(
                                        ui,
                                        "Position",
                                        &mut seek,
                                        0.0..=duration.as_secs_f32(),
                                        kit::Unit::plain(0),
                                        None,
                                    );
                                    if resp.drag_stopped() {
                                        media_action.set(Some(ferrous_capture::MediaControl::Seek(
                                            std::time::Duration::from_secs_f32(seek),
                                        )));
                                    }
                                }
                            });
                        }
                    }
                    SourceConfig::TestPattern { width, height } => {
                        kit::size(ui, width, height, (7680, 4320));
                    }
                    SourceConfig::Group => {
                        kit::note(ui, "Groups are edited in the Sources list: drag sources in or out. Moving or resizing the group moves everything in it.");
                    }
                }
            }
            if part == PropsPart::Settings {
                ui.add_space(2.0);
                kit::slider(ui, "Opacity", &mut item.transform.opacity, 0.0..=1.0, kit::Unit::PERCENT, Some(1.0));
                if !matches!(item.source, SourceConfig::ApplicationAudio { .. }) {
                    ui.add_space(theme::SPACE_XS);
                    let n = item.video_filters.len() + item.audio_filters.len();
                    kit::pair(
                        ui,
                        |ui| {
                            let text = match n {
                                0 => "Filters".to_owned(),
                                1 => "1 filter".to_owned(),
                                n => format!("{n} filters"),
                            };
                            open_filters = kit::secondary(ui, Some(Icon::Filters), &text).clicked();
                        },
                        |ui| {
                            open_transform = kit::secondary(ui, Some(Icon::Transform), "Transform").clicked();
                        },
                    );
                }
            }
            if part == PropsPart::Filters {
                let sound = matches!(item.source, SourceConfig::Media { .. } | SourceConfig::VideoDevice { .. } | SourceConfig::ApplicationAudio { .. } | SourceConfig::LinkReceiver { .. });
                let picture = !matches!(item.source, SourceConfig::ApplicationAudio { .. });
                crate::filters_ui::editor(
                    ui,
                    id,
                    picture.then_some(&mut item.video_filters),
                    sound.then_some(&mut item.audio_filters),
                    live_chain.as_ref().map(|c| &c.filters),
                );
            }
        });
        if let Some(action) = media_action.get() {
            self.engine.media_control(id, action);
        }
        if enable_browser_gpu_collection {
            let mut changed = 0;
            for source in self
                .scenes
                .scenes
                .iter_mut()
                .flat_map(|scene| &mut scene.items)
            {
                if let SourceConfig::Browser {
                    gpu_path,
                    auto_size: false,
                    ..
                } = &mut source.source
                {
                    if !*gpu_path {
                        *gpu_path = true;
                        changed += 1;
                    }
                }
            }
            self.toast(
                format!("Enabled GPU handoff for {changed} browser sources."),
                false,
            );
        }
        if open_filters {
            self.filters_win = Some(id);
        }
        if open_transform {
            self.selected = Some(id);
            self.transform_win = true;
        }
        if refresh_monitors {
            self.monitors = ferrous_capture::list_monitors();
        }
        if refresh_devices {
            self.refresh_devices();
        }
        if refresh_apps {
            self.audio_apps = ferrous_capture::list_audio_apps();
        }
        if refresh_windows
            || (self.windows.is_empty()
                && matches!(
                    self.item_mut(id).map(|i| &i.source),
                    Some(SourceConfig::WindowCapture { .. } | SourceConfig::GameCapture { .. })
                ))
        {
            self.windows = ferrous_capture::list_windows();
        }
    }
}

/// Which part of a source's properties to show.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum PropsPart {
    Settings,
    Filters,
    /// Only what makes the source what it is: it is being added.
    New,
}

/// A file: its name, and a button to pick another.
fn file_row(
    ui: &mut egui::Ui,
    label: &str,
    path: &str,
    pick: impl FnOnce() -> Option<std::path::PathBuf>,
) -> Option<std::path::PathBuf> {
    kit::label(ui, label, "");
    let (r, _) = ui.allocate_exact_size(
        Vec2::new(ui.available_width(), kit::FIELD_H),
        Sense::hover(),
    );
    ui.painter()
        .rect_filled(r, theme::radius_control(), theme::well());
    let name = std::path::Path::new(path)
        .file_name()
        .map_or_else(|| path.to_owned(), |n| n.to_string_lossy().into_owned());
    let shown = if name.is_empty() {
        "Nothing chosen"
    } else {
        &name
    };
    let mut end = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(r.shrink(3.0))
            .layout(Layout::right_to_left(Align::Center)),
    );
    let clicked = end
        .add(egui::Button::new("Browse").min_size(Vec2::new(0.0, r.height() - 6.0)))
        .clicked();
    let room = end.min_rect().left() - r.left() - 20.0;
    kit::one_line(
        ui.painter(),
        egui::pos2(r.left() + 12.0, r.center().y),
        shown,
        theme::font_ui(theme::TYPE_BODY),
        theme::text(),
        room,
    );
    ui.interact(
        r.with_max_x(end.min_rect().left()),
        ui.next_auto_id(),
        Sense::hover(),
    )
    .on_hover_text(path);
    if clicked {
        pick()
    } else {
        None
    }
}

/// A colour with its name at the left and the swatch at the right. Stored blue first.
fn color_row(ui: &mut egui::Ui, name: &str, bgra: &mut [u8; 4]) {
    ui.horizontal(|ui| {
        widgets::row_label(ui, name);
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let mut rgba = [bgra[2], bgra[1], bgra[0], bgra[3]];
            if ui.color_edit_button_srgba_unmultiplied(&mut rgba).changed() {
                *bgra = [rgba[2], rgba[1], rgba[0], rgba[3]];
            }
        });
    });
}

/// "Limit capture framerate": off captures as fast as the canvas can use (a little above its rate;
/// `most` for DXGI, which has no more to give), on caps it.
fn capture_limit_ui(ui: &mut egui::Ui, max_fps: &mut u32, most: u32) {
    let mut on = *max_fps > 0;
    let auto = if most == 60 {
        "Off: automatic, up to 60 a second."
    } else {
        "Off: automatic, a little above the canvas rate. Needs Windows 11 22H2 or later; older versions capture every frame."
    };
    if kit::switch(ui, &mut on, "Limit capture framerate")
        .on_hover_text(format!("Captures no more pictures a second than this. Every captured picture costs a copy on the graphics card, so a window or game that doesn't need the full canvas rate (a chat window, a map, a second monitor) is cheaper at 30 or less. {auto}"))
        .changed()
    {
        *max_fps = if on { 30 } else { 0 };
    }
    if *max_fps > 0 {
        *max_fps = (*max_fps).min(most);
        kit::slider(
            ui,
            "At most",
            max_fps,
            1..=most,
            kit::Unit::of(" fps"),
            Some(30),
        );
    }
}
