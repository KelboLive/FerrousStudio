use super::*;

impl FerrousApp {
    /// Per-channel window: filters (and, for devices, persisted settings).
    #[allow(deprecated)]
    pub(super) fn audio_props_window(&mut self, ctx: &egui::Context) {
        let Some(id) = self.audio_props.clone() else { return };
        let Some(ch) = self.engine.mixer().channel(&id) else {
            self.audio_props = None;
            return;
        };
        let mut open = true;
        let mut settings_changed = false;
        let title = format!("Audio: {}", ch.name.lock());
        egui::Window::new(title).id(egui::Id::new(("audio_props", &id))).open(&mut open).default_width(380.0).show(ctx, |ui| {
            // Tracks and monitoring live on the channel; persist them where the channel's settings live.
            let item_id: Option<u64> = id.strip_prefix("source-").and_then(|n| n.parse().ok());
            let (mut tracks, mut monitor) = match id.as_str() {
                "desktop" => (self.settings.audio.desktop_tracks, self.settings.audio.desktop_monitor),
                "mic" => (self.settings.audio.mic_tracks, self.settings.audio.mic_monitor),
                _ => item_id.and_then(|i| self.item_mut(i)).map(|it| (it.audio_tracks, it.audio_monitor)).unwrap_or((1, 0)),
            };
            let mut delay = match id.as_str() {
                "desktop" => self.settings.audio.desktop_delay_ms,
                "mic" => self.settings.audio.mic_delay_ms,
                _ => item_id.and_then(|i| self.item_mut(i)).map(|it| it.audio_sync_ms).unwrap_or(0),
            };
            let d0 = delay;
            let (t0, m0) = (tracks, monitor);
            widgets::section_title(ui, "Tracks");
            ui.horizontal(|ui| {
                for t in 0..6 {
                    let mut on = tracks & (1 << t) != 0;
                    if ui.checkbox(&mut on, format!("{}", t + 1)).changed() {
                        tracks ^= 1 << t;
                    }
                }
            });
            widgets::section_title(ui, "Sync offset");
            ui.horizontal(|ui| {
                ui.add(egui::DragValue::new(&mut delay).range(0..=ferrous_audio::MAX_DELAY_MS).speed(5).suffix(" ms"));
                ui.label(RichText::new("Holds this audio back to line it up with the picture.").small().color(theme::muted()));
            });
            widgets::section_title(ui, "Monitoring");
            egui::ComboBox::from_id_salt("mon").selected_text(["Off", "Monitor only (mute output)", "Monitor and output"][monitor.min(2) as usize]).show_ui(
                ui,
                |ui| {
                    ui.selectable_value(&mut monitor, 0, "Off");
                    ui.selectable_value(&mut monitor, 1, "Monitor only (mute output)");
                    ui.selectable_value(&mut monitor, 2, "Monitor and output");
                },
            );
            if monitor != 0 && id == "desktop" {
                ui.colored_label(theme::warn(), "Monitoring desktop audio on the same device will echo.");
            }
            if (tracks, monitor) != (t0, m0) {
                match id.as_str() {
                    "desktop" => {
                        self.settings.audio.desktop_tracks = tracks;
                        self.settings.audio.desktop_monitor = monitor;
                        settings_changed = true;
                    }
                    "mic" => {
                        self.settings.audio.mic_tracks = tracks;
                        self.settings.audio.mic_monitor = monitor;
                        settings_changed = true;
                    }
                    _ => {
                        if let Some(it) = item_id.and_then(|i| self.item_mut(i)) {
                            it.audio_tracks = tracks;
                            it.audio_monitor = monitor;
                        }
                    }
                }
            }
            if delay != d0 {
                match id.as_str() {
                    "desktop" => {
                        self.settings.audio.desktop_delay_ms = delay;
                        settings_changed = true;
                    }
                    "mic" => {
                        self.settings.audio.mic_delay_ms = delay;
                        settings_changed = true;
                    }
                    _ => {
                        if let Some(it) = item_id.and_then(|i| self.item_mut(i)) {
                            it.audio_sync_ms = delay;
                        }
                    }
                }
            }
            ui.separator();
            widgets::section_title(ui, "Filters");
            match id.as_str() {
                "desktop" | "mic" => {
                    let list = if id == "desktop" { &mut self.settings.audio.desktop_filters } else { &mut self.settings.audio.mic_filters };
                    let before = list.clone();
                    crate::filters_ui::audio_filters(ui, &id, list, Some(&ch.filters));
                    settings_changed |= *list != before;
                }
                other => {
                    let item_id: Option<u64> = other.strip_prefix("source-").and_then(|n| n.parse().ok());
                    if let Some(item) = item_id.and_then(|i| self.item_mut(i)) {
                        crate::filters_ui::audio_filters(ui, other, &mut item.audio_filters, Some(&ch.filters));
                    }
                }
            }
        });
        if settings_changed {
            if let Err(e) = self.engine.apply_settings(self.settings.clone()) {
                self.toast(e.to_string(), true);
            }
            let _ = self.library.save_profile(&self.active.profile, &self.settings);
        }
        if !open {
            self.audio_props = None;
        }
    }

    #[allow(deprecated)]
    pub(super) fn toasts_overlay(&mut self, ctx: &egui::Context) {
        if self.toasts.is_empty() {
            return;
        }
        let mut clicked: Option<ToastAction> = None;
        let mut dismiss: Option<usize> = None;
        egui::Area::new(egui::Id::new("toasts")).anchor(Align2::RIGHT_BOTTOM, [-16.0, -40.0]).show(ctx, |ui| {
            for (n, t) in self.toasts.iter().enumerate() {
                let color = if t.error { theme::live() } else { theme::ok() };
                egui::Frame::new()
                    .fill(theme::surface())
                    .stroke(Stroke::new(1.0, color))
                    .corner_radius(CornerRadius::same(8))
                    .inner_margin(egui::Margin::symmetric(12, 8))
                    .show(ui, |ui| {
                        ui.set_max_width(420.0);
                        ui.label(&t.text);
                        if let Some(d) = &t.detail {
                            ui.label(RichText::new(d).small().color(theme::muted()));
                        }
                        if let Some(a) = &t.action {
                            let label = match a {
                                ToastAction::Undo => "↶ Undo".to_string(),
                                ToastAction::Fix(f) => f.label().to_string(),
                                ToastAction::Open { label, .. } => label.clone(),
                            };
                            ui.horizontal(|ui| {
                                if ui.button(label).clicked() {
                                    clicked = Some(a.clone());
                                    dismiss = Some(n);
                                }
                            });
                        }
                    });
                ui.add_space(6.0);
            }
        });
        if let Some(n) = dismiss {
            self.toasts.remove(n);
        }
        match clicked {
            Some(ToastAction::Undo) => self.undo_edit(),
            Some(ToastAction::Fix(f)) => self.apply_fix(f),
            Some(ToastAction::Open { url, .. }) => ctx.open_url(egui::OpenUrl::new_tab(url)),
            None => {}
        }
    }
}
