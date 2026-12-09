// Moved verbatim from app/mod.rs (APP-SPLIT-PLAN-2, commit 4).
use super::*;

impl FerrousApp {
    pub(super) fn properties_dock(&mut self, ui: &mut egui::Ui) {
        if let Some(id) = self.selected {
            self.properties_contents(ui, id, PropsPart::All);
        }
    }

    /// A source's properties: its settings and transform, its filters, or
    /// both (the Properties dock). The Properties and Filters windows opened
    /// from a source's right-click menu show one part each, as in OBS.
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
        let Some(item) = self.item_mut(id) else {
            return;
        };
        let dxgi = matches!(item.source, SourceConfig::DxgiDisplayCapture { .. });
        theme::card().show(ui, |ui| {
            ui.set_width(ui.available_width());
            if part == PropsPart::All {
                widgets::dock_title(ui, &format!("Properties · {}", item.source.kind_label()));
            }
            if let Some((_, Some(err))) = &info {
                ui.colored_label(theme::warn(), err);
            }
            if part != PropsPart::Filters {
                match &mut item.source {
                    SourceConfig::DisplayCapture { monitor_index, capture_cursor, max_fps, .. }
                    | SourceConfig::DxgiDisplayCapture { monitor_index, capture_cursor, max_fps, .. } => {
                        ui.horizontal(|ui| {
                            let text = monitors
                                .get(*monitor_index)
                                .map(|m| format!("{} ({}×{})", m.name, m.width, m.height))
                                .unwrap_or_else(|| format!("Display {}", *monitor_index + 1));
                            egui::ComboBox::from_id_salt("monitor").selected_text(text).width(200.0).show_ui(ui, |ui| {
                                for m in &monitors {
                                    ui.selectable_value(monitor_index, m.index, format!("{} ({}×{})", m.name, m.width, m.height));
                                }
                            });
                            if ui.small_button("⟳").clicked() {
                                refresh_monitors = true;
                            }
                        });
                        ui.checkbox(capture_cursor, "Capture cursor");
                        if dxgi {
                            capture_limit_ui_dxgi(ui, max_fps);
                        } else {
                            capture_limit_ui(ui, max_fps);
                        }
                    }
                    SourceConfig::WindowCapture { title_contains, capture_cursor, max_fps, .. } => {
                        ui.horizontal(|ui| {
                            egui::ComboBox::from_id_salt("window")
                                .selected_text(if title_contains.is_empty() { "Select a window" } else { title_contains.as_str() })
                                .width(200.0)
                                .show_ui(ui, |ui| {
                                    for w in &windows {
                                        let label = if w.process.is_empty() { w.title.clone() } else { format!("[{}] {}", w.process, w.title) };
                                        ui.selectable_value(title_contains, w.title.clone(), label);
                                    }
                                });
                            if ui.small_button("⟳").clicked() {
                                refresh_windows = true;
                            }
                        });
                        ui.label(RichText::new("Matches any window whose title contains this text:").small().color(theme::muted()));
                        ui.text_edit_singleline(title_contains);
                        ui.checkbox(capture_cursor, "Capture cursor");
                        capture_limit_ui(ui, max_fps);
                    }
                    SourceConfig::GameCapture { program, capture_cursor, capture_audio, max_fps } => {
                        ui.horizontal(|ui| {
                            egui::ComboBox::from_id_salt("game_program")
                                .selected_text(if program.is_empty() { "Detect automatically" } else { program.as_str() })
                                .width(200.0)
                                .show_ui(ui, |ui| {
                                    ui.selectable_value(program, String::new(), "Detect automatically");
                                    let mut seen = std::collections::BTreeSet::new();
                                    for w in &windows {
                                        if !w.process.is_empty() && seen.insert(w.process.clone()) {
                                            ui.selectable_value(program, w.process.clone(), &w.process);
                                        }
                                    }
                                });
                            if ui.small_button("⟳").clicked() {
                                refresh_windows = true;
                            }
                        });
                        ui.label(RichText::new("Automatic follows the full-screen or borderless game in front, and picks it up again when it restarts. Nothing is injected into the game, so anti-cheat is fine with it.").small().color(theme::muted()));
                        ui.checkbox(capture_cursor, "Capture cursor");
                        capture_limit_ui(ui, max_fps);
                        ui.checkbox(capture_audio, "Capture the game's audio").on_hover_text("Records only the detected game's sound (and programs it starts), into its own mixer channel, so it follows the game and leaves out Discord, music and the like. If Desktop audio is on too, you will hear the game twice: turn one off.");
                    }
                    SourceConfig::Image { path } => {
                        ui.horizontal(|ui| {
                            ui.label(RichText::new(path.display().to_string()).small());
                            if ui.small_button("Browse…").clicked() {
                                if let Some(p) = rfd::FileDialog::new().add_filter("Images", &["png", "jpg", "jpeg", "bmp", "gif", "webp"]).pick_file() {
                                    *path = p;
                                }
                            }
                        });
                    }
                    SourceConfig::Color { bgra, width, height } => {
                        let mut rgba = [bgra[2], bgra[1], bgra[0], bgra[3]];
                        ui.horizontal(|ui| {
                            widgets::row_label(ui, "Color");
                            if ui.color_edit_button_srgba_unmultiplied(&mut rgba).changed() {
                                *bgra = [rgba[2], rgba[1], rgba[0], rgba[3]];
                            }
                            widgets::row_label(ui, "Size");
                            ui.add(egui::DragValue::new(width).range(1..=7680));
                            ui.add(egui::DragValue::new(height).range(1..=4320));
                        });
                    }
                    SourceConfig::VideoDevice { device, resolution, fps, audio_device, .. } => {
                        ui.horizontal(|ui| {
                            egui::ComboBox::from_id_salt("vdev")
                                .selected_text(if device.is_empty() { "Select a device" } else { device.as_str() })
                                .width(200.0)
                                .show_ui(ui, |ui| {
                                    for d in &video_devices {
                                        ui.selectable_value(device, d.clone(), d);
                                    }
                                });
                            if ui.small_button("⟳").clicked() {
                                refresh_devices = true;
                            }
                        });
                        let mut custom = resolution.is_some();
                        ui.horizontal(|ui| {
                            if ui.checkbox(&mut custom, "Resolution").changed() {
                                *resolution = custom.then_some([1920, 1080]);
                            }
                            if let Some([w, h]) = resolution {
                                ui.add(egui::DragValue::new(w).range(16..=7680));
                                ui.add(egui::DragValue::new(h).range(16..=4320));
                            }
                        });
                        let mut custom_fps = fps.is_some();
                        ui.horizontal(|ui| {
                            if ui.checkbox(&mut custom_fps, "FPS").changed() {
                                *fps = custom_fps.then_some(30);
                            }
                            if let Some(f) = fps {
                                ui.add(egui::DragValue::new(f).range(1..=240));
                            }
                        });
                        egui::ComboBox::from_id_salt("adev")
                            .selected_text(audio_device.clone().unwrap_or_else(|| "No device audio".into()))
                            .width(240.0)
                            .show_ui(ui, |ui| {
                                ui.selectable_value(audio_device, None, "No device audio");
                                for d in &dshow_audio {
                                    ui.selectable_value(audio_device, Some(d.clone()), d);
                                }
                            });
                    }
                    SourceConfig::Text { text, from_file, font, size, bgra, outline, background, align, wrap_width } => {
                        let mut use_file = from_file.is_some();
                        if widgets::tip(ui.checkbox(&mut use_file, "Read from file"), "Read from file").changed() {
                            *from_file = if use_file { rfd::FileDialog::new().add_filter("Text", &["txt"]).pick_file() } else { None };
                        }
                        match from_file {
                            Some(p) => {
                                ui.label(RichText::new(p.display().to_string()).small());
                            }
                            None => {
                                ui.add(egui::TextEdit::multiline(text).desired_rows(3).desired_width(f32::INFINITY));
                            }
                        }
                        ui.horizontal(|ui| {
                            widgets::row_label(ui, "Font");
                            ui.add(egui::TextEdit::singleline(font).hint_text("default (Segoe UI)").desired_width(130.0));
                            if ui.small_button("…").clicked() {
                                if let Some(p) = rfd::FileDialog::new().add_filter("Fonts", &["ttf", "otf", "ttc"]).pick_file() {
                                    *font = p.display().to_string();
                                }
                            }
                            ui.add(egui::DragValue::new(size).range(4.0..=512.0).suffix(" px"));
                        });
                        ui.horizontal(|ui| {
                            let mut rgba = [bgra[2], bgra[1], bgra[0], bgra[3]];
                            widgets::row_label(ui, "Color");
                            if ui.color_edit_button_srgba_unmultiplied(&mut rgba).changed() {
                                *bgra = [rgba[2], rgba[1], rgba[0], rgba[3]];
                            }
                            let mut bg = [background[2], background[1], background[0], background[3]];
                            widgets::row_label(ui, "Background");
                            if ui.color_edit_button_srgba_unmultiplied(&mut bg).changed() {
                                *background = [bg[2], bg[1], bg[0], bg[3]];
                            }
                        });
                        ui.horizontal(|ui| {
                            let mut oc = [outline.0[2], outline.0[1], outline.0[0], outline.0[3]];
                            widgets::row_label(ui, "Outline");
                            if ui.color_edit_button_srgba_unmultiplied(&mut oc).changed() {
                                outline.0 = [oc[2], oc[1], oc[0], oc[3]];
                            }
                            ui.add(egui::DragValue::new(&mut outline.1).range(0..=32).suffix(" px"));
                        });
                        ui.horizontal(|ui| {
                            for (a, l) in [(TextAlign::Left, "Left"), (TextAlign::Center, "Center"), (TextAlign::Right, "Right")] {
                                ui.selectable_value(align, a, l);
                            }
                            ui.add(egui::DragValue::new(wrap_width).range(0..=7680).prefix("wrap ").suffix(" px"));
                        });
                    }
                    SourceConfig::LinkReceiver { sender, pin } => {
                        let found = ferrous_link::discovered();
                        egui::ComboBox::from_id_salt("linksrc").selected_text(if sender.is_empty() { "Select a sender" } else { sender.as_str() }).width(220.0).show_ui(ui, |ui| {
                            for a in &found {
                                let pc = if a.computer.is_empty() { String::new() } else { format!(" on {}", a.computer) };
                                let label = format!("{}{pc}  ({}×{} {:?}{})", a.name.trim(), a.width, a.height, a.codec, if a.encrypted { ", PIN" } else { "" });
                                ui.selectable_value(sender, a.name.trim().to_string(), label);
                            }
                            if found.is_empty() {
                                ui.label(RichText::new("No senders found yet…").small().color(theme::muted()));
                                ui.label(
                                    RichText::new("Senders announce themselves on UDP port 47777. If yours never shows up, allow Ferrous Studio through Windows Firewall on both PCs (for Private networks), and make sure Windows sees your network as Private, not Public.")
                                        .small()
                                        .color(theme::muted()),
                                );
                            }
                        });
                        ui.horizontal(|ui| {
                            ui.label("or address");
                            ui.add(egui::TextEdit::singleline(sender).hint_text("192.168.1.20:47778").desired_width(150.0));
                        });
                        ui.horizontal(|ui| {
                            ui.label("PIN");
                            ui.add(egui::TextEdit::singleline(pin).desired_width(80.0).password(true));
                        });
                        if let Some(st) = ferrous_link::receiver::stats_for(sender) {
                            use std::sync::atomic::Ordering::Relaxed;
                            if st.connected.load(Relaxed) {
                                ui.colored_label(theme::ok(), format!(
                                    "● Connected to {} ({}): {} fps, {:.1} Mbps, ~{} ms latency, {} ms RTT",
                                    st.sender_name.lock(), st.codec.lock(), st.fps.load(Relaxed),
                                    st.kbps.load(Relaxed) as f32 / 1000.0, st.latency_ms.load(Relaxed), st.rtt_ms.load(Relaxed)
                                ));
                            } else if let Some(e) = st.error.lock().clone() {
                                ui.colored_label(theme::warn(), e);
                            }
                        }
                        ui.ctx().request_repaint_after(std::time::Duration::from_millis(500));
                    }
                    SourceConfig::ObsPlugin { type_id, settings, .. } => crate::obs_ui::properties(ui, id, type_id, settings),
                    SourceConfig::Plugin { plugin, settings } => {
                        ui.label(RichText::new(plugin.as_str()).small().color(theme::muted()));
                        ui.add(egui::TextEdit::multiline(settings).desired_rows(3).desired_width(f32::INFINITY).hint_text("{ } settings JSON"));
                    }
                    SourceConfig::Clone { source } => {
                        let shown = clone_targets.iter().find(|(i, _)| i == source).map(|(_, n)| n.clone());
                        egui::ComboBox::from_id_salt("clone_of").selected_text(shown.clone().unwrap_or_else(|| "Original missing".into())).width(240.0).show_ui(ui, |ui| {
                            for (i, n) in &clone_targets {
                                ui.selectable_value(source, *i, n);
                            }
                        });
                        if shown.is_none() {
                            ui.colored_label(theme::warn(), "The original was removed. Pick another source.");
                        }
                        ui.label(RichText::new("Shows the original's live picture. Its own filters aren't copied; add this item's own below.").small().color(theme::muted()));
                    }
                    SourceConfig::Scene { name } => {
                        egui::ComboBox::from_id_salt("nested").selected_text(name.clone()).width(200.0).show_ui(ui, |ui| {
                            for n in &scene_names {
                                ui.selectable_value(name, n.clone(), n);
                            }
                        });
                    }
                    SourceConfig::Browser { url, width, height, fps, css, .. } => {
                        ui.add(egui::TextEdit::singleline(url).hint_text("https://…").desired_width(f32::INFINITY));
                        ui.horizontal(|ui| {
                            ui.add(egui::DragValue::new(width).range(16..=3840));
                            ui.label("×");
                            ui.add(egui::DragValue::new(height).range(16..=2160));
                            ui.add(egui::DragValue::new(fps).range(1..=60).suffix(" fps"));
                        });
                        ui.label(RichText::new("Custom CSS").small().color(theme::muted()));
                        ui.add(egui::TextEdit::multiline(css).desired_rows(2).desired_width(f32::INFINITY).hint_text("body { background: transparent; }"));
                        ui.label(RichText::new("Rendered by Microsoft Edge (headless), transparent background.").small().color(theme::muted()));
                    }
                    SourceConfig::ApplicationAudio { process } => {
                        ui.horizontal(|ui| {
                            egui::ComboBox::from_id_salt("app")
                                .selected_text(if process.is_empty() { "Select an app" } else { process.as_str() })
                                .width(200.0)
                                .show_ui(ui, |ui| {
                                    for a in &audio_apps {
                                        ui.selectable_value(process, a.clone(), a);
                                    }
                                });
                            if ui.small_button("⟳").clicked() {
                                refresh_apps = true;
                            }
                        });
                        ui.label(RichText::new("Captures just this app's sound (Windows 10 2004 or later).").small().color(theme::muted()));
                    }
                    SourceConfig::Media { input, looping, hw_decode } => {
                        ui.horizontal(|ui| {
                            ui.add(egui::TextEdit::singleline(input).hint_text("file path or URL").desired_width(190.0));
                            if ui.small_button("Browse…").clicked() {
                                if let Some(p) = rfd::FileDialog::new().pick_file() {
                                    *input = p.display().to_string();
                                }
                            }
                        });
                        ui.checkbox(looping, "Loop");
                        ui.checkbox(hw_decode, "Hardware decoding");
                    }
                    SourceConfig::TestPattern { width, height } => {
                        ui.horizontal(|ui| {
                            widgets::row_label(ui, "Size");
                            ui.add(egui::DragValue::new(width).range(16..=7680));
                            ui.add(egui::DragValue::new(height).range(16..=4320));
                        });
                    }
                    SourceConfig::Group => {
                        ui.label(
                            RichText::new("Groups are edited in the Sources list: move items in or out, and this item's transform applies to the whole group.")
                                .small()
                                .color(theme::muted()),
                        );
                    }
                }
                ui.separator();
                // Position, size, crop and rotation are edited on the canvas
                // (and the right-click Transform menu), as in OBS.
                ui.horizontal(|ui| {
                    widgets::row_label(ui, "Opacity");
                    ui.add(egui::Slider::new(&mut item.transform.opacity, 0.0..=1.0));
                });
                ui.label(
                    RichText::new("Move, resize and rotate this source on the canvas: drag it, drag a handle (Shift: free aspect), Alt + drag a handle to crop. Right-click it for Fit, Center and Rotate.")
                        .small()
                        .color(theme::muted()),
                );
            }
            if part != PropsPart::Settings {
                egui::CollapsingHeader::new(format!("Filters ({})", item.video_filters.len()))
                    .id_salt("vfilters")
                    .show(ui, |ui| crate::filters_ui::video_filters(ui, "vf", &mut item.video_filters));
                if matches!(item.source, SourceConfig::Media { .. } | SourceConfig::VideoDevice { .. } | SourceConfig::ApplicationAudio { .. } | SourceConfig::LinkReceiver { .. }) {
                    egui::CollapsingHeader::new(format!("Audio filters ({})", item.audio_filters.len()))
                        .id_salt("afilters")
                        .show(ui, |ui| crate::filters_ui::audio_filters(ui, "af", &mut item.audio_filters, live_chain.as_ref().map(|c| &c.filters)));
                }
            }
        });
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
    All,
    Settings,
    Filters,
}

/// "Limit capture framerate": off captures as fast as the canvas can use (a little above its rate), on caps it.
pub(super) fn capture_limit_ui(ui: &mut egui::Ui, max_fps: &mut u32) {
    ui.horizontal(|ui| {
        let mut on = *max_fps > 0;
        if ui
            .checkbox(&mut on, "Limit capture framerate")
            .on_hover_text("Captures no more pictures a second than this. Every captured picture costs a copy on the graphics card, so a window or game that doesn't need the full canvas rate (a chat window, a map, a secondary monitor) is cheaper at 30 or less. Off: automatic, a little above the canvas rate. Needs Windows 11 22H2 or later; older versions capture every frame.")
            .changed()
        {
            *max_fps = if on { 30 } else { 0 };
        }
        if *max_fps > 0 {
            ui.add(egui::DragValue::new(max_fps).range(1..=240).suffix(" fps"));
        }
    });
}

/// "Limit capture framerate" for DXGI: Desktop Duplication acquires at most 60
/// pictures a second, so automatic means 60 (not the canvas rate), and the
/// control stops at 60 instead of promising more.
pub(super) fn capture_limit_ui_dxgi(ui: &mut egui::Ui, max_fps: &mut u32) {
    ui.horizontal(|ui| {
        let mut on = *max_fps > 0;
        if ui
            .checkbox(&mut on, "Limit capture framerate")
            .on_hover_text("Captures no more pictures a second than this. DXGI captures up to 60 a second. Off: automatic, 60 a second. Every captured picture costs a copy on the graphics card, so a monitor that needs less than the full canvas rate is cheaper at 30 or less.")
            .changed()
        {
            *max_fps = if on { 30 } else { 0 };
        }
        if *max_fps > 0 {
            ui.add(egui::DragValue::new(max_fps).range(1..=60).suffix(" fps"));
        } else {
            ui.label(
                RichText::new("Automatic (60 fps)")
                    .small()
                    .color(theme::muted()),
            );
        }
    });
    if *max_fps > 60 {
        ui.label(
            RichText::new("DXGI captures up to 60 pictures a second; higher values are capped.")
                .small()
                .color(theme::muted()),
        );
    }
}
