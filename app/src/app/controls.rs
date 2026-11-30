use super::*;

impl FerrousApp {
    pub(super) fn controls_dock(&mut self, ui: &mut egui::Ui) {
        if self.settings.ui.simple_mode {
            return self.simple_controls(ui);
        }
        theme::card().show(ui, |ui| {
            ui.set_width(ui.available_width());
            // Two primary buttons, Settings/Recordings, then one collapsed "More" row for replay,
            // the virtual camera and studio mode. The dock no longer has to fit seven rows, so the
            // buttons keep their size on small windows.
            let gap = ui.spacing().item_spacing.y;
            let full = 2.0 * 40.0 + 28.0 + 20.0 + 22.0 + 5.0 * gap + 12.0;
            self.controls_compact = ui.available_height() < full;
            let action_h = if self.controls_compact { 32.0 } else { 40.0 };
            ui.horizontal(|ui| {
                widgets::dock_title(ui, "Controls");
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.small_button("📁").on_hover_text("Recordings: open the folder").clicked() {
                        open_folder(&self.settings.record.folder);
                    }
                    if ui.small_button("⚙").on_hover_text("Settings").clicked() {
                        self.settings_win.open_with(&self.settings, &self.scenes);
                    }
                });
            });
            let recording = self.engine.is_recording();
            let label = if self.is_starting(StartKind::Record) {
                "Starting…"
            } else if recording {
                "Stop Recording"
            } else {
                "Start Recording"
            };
            if widgets::action_button_h(ui, label, recording, action_h).clicked() {
                self.request_start(crate::preflight::Kind::Record);
            }
            let streaming = self.engine.is_streaming();
            let label = if self.is_starting(StartKind::Stream) {
                "Starting…"
            } else if streaming {
                "Stop Streaming"
            } else {
                "Start Streaming"
            };
            if widgets::action_button_h(ui, label, streaming, action_h).clicked() {
                self.request_start(crate::preflight::Kind::Stream);
            }
            self.settings_and_recordings(ui);
            // Keep the secondary controls visible whenever one of them is running, so Stop is never
            // hidden behind a collapsed row.
            let secondary_active = self.engine.is_replay_active() || self.engine.virtual_camera_status().is_some() || self.studio_mode;
            let mut more = egui::CollapsingHeader::new(RichText::new("More").small().color(theme::muted())).id_salt("controls_more");
            if secondary_active {
                more = more.open(Some(true));
            }
            more.show(ui, |ui| {
                self.replay_and_vcam(ui);
                let label = if self.studio_mode { "Exit Studio Mode" } else { "Studio Mode" };
                let row_h = if self.controls_compact { 24.0 } else { 28.0 };
                if ui
                    .add_sized([ui.available_width(), row_h], egui::Button::selectable(self.studio_mode, label))
                    .on_hover_text("Edit the next scene privately in a second preview, then push it live with Transition.")
                    .clicked()
                {
                    self.studio_mode = !self.studio_mode;
                    self.studio_scene = self.scenes.current;
                    self.selected = None;
                }
            });
        });
    }

    /// The Simple layout's controls: two big buttons and little else.
    pub(super) fn simple_controls(&mut self, ui: &mut egui::Ui) {
        use crate::preflight::Kind as Start;
        use StartKind as Start2;
        self.controls_compact = false;
        theme::card().show(ui, |ui| {
            ui.set_width(ui.available_width());
            widgets::dock_title(ui, "Controls");
            let big = |ui: &mut egui::Ui, text: &str, active: bool| -> egui::Response {
                let base = if active { theme::live() } else { theme::accent().linear_multiply(0.75) };
                ui.add_sized(
                    [ui.available_width(), 52.0],
                    egui::Button::new(RichText::new(text).size(18.0).strong().color(Color32::WHITE)).fill(base).corner_radius(10),
                )
            };
            let recording = self.engine.is_recording();
            let label = if self.is_starting(Start2::Record) {
                "…  Starting"
            } else if recording {
                "■  Stop Recording"
            } else {
                "●  Start Recording"
            };
            if big(ui, label, recording).on_hover_text("Saves a video of what's in the preview.").clicked() {
                self.request_start(Start::Record);
            }
            let st = self.engine.status();
            let hint = if recording {
                format!("Recording… {}", fmt_duration(st.recording.elapsed))
            } else {
                format!("Saves to {}", self.settings.record.folder.display())
            };
            ui.label(RichText::new(hint).small().color(theme::muted()));
            ui.add_space(6.0);
            let streaming = self.engine.is_streaming();
            let label = if self.is_starting(Start2::Stream) {
                "…  Starting"
            } else if streaming {
                "■  Stop Streaming"
            } else {
                "📡  Go Live"
            };
            if big(ui, label, streaming).on_hover_text("Streams the preview to your streaming service.").clicked() {
                self.request_start(Start::Stream);
            }
            let hint = if streaming { format!("Live… {}", fmt_duration(st.streaming.elapsed)) } else { format!("To {}", self.settings.stream.service) };
            ui.label(RichText::new(hint).small().color(theme::muted()));
            ui.add_space(8.0);
            self.settings_and_recordings(ui);
            egui::CollapsingHeader::new(RichText::new("More").small().color(theme::muted())).id_salt("simple_more").show(ui, |ui| {
                self.replay_and_vcam(ui);
            });
        });
    }

    /// Settings and Recordings, sharing the row evenly so they stay centred at any dock width (and
    /// stacking when it is too narrow for both labels).
    pub(super) fn settings_and_recordings(&mut self, ui: &mut egui::Ui) {
        let full = ui.available_width();
        let gap = ui.spacing().item_spacing.x;
        let (settings, recordings) = if full >= 220.0 {
            let w = (full - gap) / 2.0;
            ui.horizontal(|ui| {
                (ui.add_sized([w, 28.0], egui::Button::new("⚙ Settings")).clicked(), ui.add_sized([w, 28.0], egui::Button::new("📁 Recordings")).clicked())
            })
            .inner
        } else {
            (ui.add_sized([full, 28.0], egui::Button::new("⚙ Settings")).clicked(), ui.add_sized([full, 28.0], egui::Button::new("📁 Recordings")).clicked())
        };
        if settings {
            self.settings_win.open_with(&self.settings, &self.scenes);
        }
        if recordings {
            open_folder(&self.settings.record.folder);
        }
    }

    /// Instant replay and the virtual camera.
    pub(super) fn replay_and_vcam(&mut self, ui: &mut egui::Ui) {
        let row_h = if self.controls_compact { 24.0 } else { 28.0 };
        let replay = self.engine.is_replay_active();
        // Side by side when both labels fit, stacked full-width when the
        // dock is narrow (a fixed minimum width ran past the dock edge).
        let label = if self.is_starting(StartKind::Replay) {
            "Starting…"
        } else if replay {
            "Stop Replay Buffer"
        } else {
            "Start Replay Buffer"
        };
        let (mut toggle, mut save) = (false, false);
        let full = ui.available_width();
        if full >= 300.0 {
            ui.horizontal(|ui| {
                let w = (full - ui.spacing().item_spacing.x) / 2.0;
                toggle = ui
                    .add_sized([w, row_h], egui::Button::selectable(replay, label))
                    .on_hover_text("Keeps the last few seconds in memory so you can save a replay after something happens.")
                    .clicked();
                save = ui
                    .add_enabled_ui(replay, |ui| {
                        ui.add_sized([w, row_h], egui::Button::new("💾 Save Replay"))
                            .on_hover_text("Saves the last stretch of the replay buffer to a file. Available while the buffer is running.")
                    })
                    .inner
                    .clicked();
            });
        } else {
            toggle = ui
                .add_sized([full, row_h], egui::Button::selectable(replay, label))
                .on_hover_text("Keeps the last few seconds in memory so you can save a replay after something happens.")
                .clicked();
            save = ui
                .add_enabled_ui(replay, |ui| {
                    ui.add_sized([full, row_h], egui::Button::new("💾 Save Replay"))
                        .on_hover_text("Saves the last stretch of the replay buffer to a file. Available while the buffer is running.")
                })
                .inner
                .clicked();
        }
        if toggle {
            self.perform(HotkeyAction::ToggleReplayBuffer);
        }
        if save {
            self.perform(HotkeyAction::SaveReplay);
        }
        let vcam = self.engine.virtual_camera_status();
        let label = match vcam {
            None => "Start Virtual Camera".to_string(),
            Some((true, _)) => "Stop Virtual Camera  ·  in use".to_string(),
            Some((false, _)) => "Stop Virtual Camera".to_string(),
        };
        let r = ui.add_sized([ui.available_width(), row_h], egui::Button::selectable(vcam.is_some(), label)).on_hover_text(
            "\"Ferrous Studio Virtual Camera\" (1080p30) for Zoom, Teams, Discord, browsers… Needs Windows 11 and the camera installed once (Tools → Install Virtual Camera).",
        );
        if r.clicked() {
            if vcam.is_some() {
                self.engine.stop_virtual_camera();
            } else if let Err(e) = self.engine.start_virtual_camera() {
                self.toast(format!("{e:#}"), true);
            }
        }
        if vcam.is_some() {
            ui.ctx().request_repaint_after(std::time::Duration::from_millis(500));
        }
    }
}
