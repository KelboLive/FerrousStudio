// Moved verbatim from settings_ui.rs (APP-SPLIT-PLAN-2, commit 2).
use super::*;

impl SettingsWindow {
    pub(in crate::settings_ui) fn advanced_tab(
        &mut self,
        ui: &mut egui::Ui,
        probe: &ProbeState,
    ) -> bool {
        let focus = self.pending_field_path();
        let mut reprobe = false;
        egui::Grid::new("adv")
            .num_columns(2)
            .spacing([theme::SPACE_L, theme::SPACE_S])
            .show(ui, |ui| {
                focus_row_label(ui, "ffmpeg_path", "FFmpeg path", focus.as_deref());
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = theme::SPACE_S;
                    ui.add(
                        egui::TextEdit::singleline(&mut self.draft.ffmpeg_path)
                            .hint_text("auto: next to Ferrous Studio.exe, then PATH")
                            .desired_width(330.0),
                    )
                    .accessible_name("FFmpeg path");
                    if button(
                        ui,
                        "Browse…",
                        Btn::Secondary,
                        true,
                        theme::control_height_compact(),
                        None,
                    ) {
                        if let Some(f) = rfd::FileDialog::new()
                            .add_filter("ffmpeg", &["exe"])
                            .pick_file()
                        {
                            self.draft.ffmpeg_path = f.display().to_string();
                        }
                    }
                });
                ui.end_row();
            });
        section(ui, "Remote control (obs-websocket compatible)");
        let r = &mut self.draft.remote;
        let remote_enabled = crate::widgets::tip(
            ui.checkbox(&mut r.enabled, "Enable remote control server")
                .accessible_name("Enable remote control server"),
            "Enable remote control server",
        );
        focus_mark(ui, remote_enabled, "remote.enabled", focus.as_deref());
        ui.add_space(theme::SPACE_S);
        egui::Grid::new("adv_remote")
            .num_columns(2)
            .spacing([theme::SPACE_L, theme::SPACE_S])
            .show(ui, |ui| {
                focus_row_label(ui, "remote.port", "Port", focus.as_deref());
                ui.add(DragValue::new(&mut r.port).range(1024..=65535))
                    .accessible_name("Remote port");
                ui.end_row();
                focus_row_label(ui, "remote.password", "Password", focus.as_deref());
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = theme::SPACE_S;
                    ui.add(
                        egui::TextEdit::singleline(&mut r.password)
                            .password(!self.show_key)
                            .desired_width(160.0),
                    )
                    .accessible_name("Remote password");
                    ui.toggle_value(&mut self.show_key, "Show")
                        .accessible_name("Show remote password");
                });
                ui.end_row();
            });
        let allow_network = crate::widgets::tip(
            ui.checkbox(&mut r.allow_network, "Let other PCs on my network connect")
                .accessible_name("Allow remote control from the network"),
            "Let other PCs on my network connect",
        );
        focus_mark(ui, allow_network, "remote.allow_network", focus.as_deref());
        if r.enabled && r.allow_network && r.password.is_empty() {
            ui.colored_label(
                theme::warn(),
                "Set a password: other PCs can't connect without one.",
            );
        } else if r.enabled && !r.allow_network && r.password.is_empty() {
            ui.label(
                RichText::new("Only apps on this PC can connect.")
                    .font(theme::font_ui(theme::TYPE_MICRO))
                    .color(theme::muted()),
            );
        }
        ui.label(
            RichText::new("Works with tools built for OBS WebSocket 5: Stream Deck, Touch Portal, Streamer.bot, TikFinity and others.")
                .font(theme::font_ui(theme::TYPE_MICRO))
                .color(theme::muted()),
        );
        section(ui, "Plugins");
        let plugins = ferrous_plugins::list();
        if plugins.is_empty() {
            ui.label(
                RichText::new(
                    "No plugins installed. Put plugin DLLs in %APPDATA%\\Ferrous Studio\\plugins.",
                )
                .font(theme::font_ui(theme::TYPE_MICRO))
                .color(theme::muted()),
            );
        }
        for (id, name, kind) in plugins {
            ui.label(format!("{name}  ({id}, {kind:?})"));
        }
        section(ui, "Encoders on this PC");
        if button(
            ui,
            "Re-scan",
            Btn::Ghost,
            true,
            theme::control_height_compact(),
            None,
        ) {
            reprobe = true;
        }
        ui.add_space(theme::SPACE_XS);
        match probe {
            ProbeState::Running => {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label("Testing encoders…");
                });
            }
            ProbeState::Failed(e) => {
                ui.colored_label(theme::live(), e);
            }
            ProbeState::Done(p) => {
                ui.label(
                    RichText::new(&p.ffmpeg_version)
                        .font(theme::font_ui(theme::TYPE_MICRO))
                        .color(theme::muted()),
                );
                for e in &p.working {
                    ui.label(RichText::new(format!("✔ {}", e.display_name())).color(theme::ok()));
                }
                for (e, why) in &p.failed {
                    ui.label(
                        RichText::new(format!("✖ {}", e.display_name())).color(theme::muted()),
                    )
                    .on_hover_text(why);
                }
                let missing: Vec<_> = catalog::ENCODERS
                    .iter()
                    .filter(|e| {
                        !p.working.iter().any(|w| w.name == e.name)
                            && !p.failed.iter().any(|(f, _)| f.name == e.name)
                    })
                    .map(|e| e.name)
                    .collect();
                if !missing.is_empty() {
                    ui.label(
                        RichText::new(format!("Not in this FFmpeg build: {}", missing.join(", ")))
                            .font(theme::font_ui(theme::TYPE_MICRO))
                            .color(theme::muted()),
                    );
                }
            }
        }
        reprobe
    }
}
