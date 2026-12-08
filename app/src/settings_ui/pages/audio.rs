// Moved verbatim from settings_ui.rs (APP-SPLIT-PLAN-2, commit 2).
use super::*;

impl SettingsWindow {
    pub(in crate::settings_ui) fn audio_tab(&mut self, ui: &mut egui::Ui) {
        let focus = self.pending_field_path();
        let a = &mut self.draft.audio;
        egui::Grid::new("audio")
            .num_columns(2)
            .spacing([theme::SPACE_L, theme::SPACE_S])
            .show(ui, |ui| {
                focus_row_label(
                    ui,
                    "audio.desktop_device",
                    "Desktop audio",
                    focus.as_deref(),
                );
                ui.horizontal(|ui| {
                    let enabled = ui
                        .checkbox(&mut a.desktop_enabled, "")
                        .accessible_name("Desktop audio enabled");
                    focus_mark(ui, enabled, "audio.desktop_enabled", focus.as_deref());
                    device_picker(
                        ui,
                        "desk",
                        "Desktop audio device",
                        &mut a.desktop_device,
                        &self.outputs,
                    );
                });
                ui.end_row();
                focus_row_label(ui, "audio.mic_device", "Microphone", focus.as_deref());
                ui.horizontal(|ui| {
                    let enabled = ui
                        .checkbox(&mut a.mic_enabled, "")
                        .accessible_name("Microphone enabled");
                    focus_mark(ui, enabled, "audio.mic_enabled", focus.as_deref());
                    device_picker(
                        ui,
                        "mic",
                        "Microphone device",
                        &mut a.mic_device,
                        &self.inputs,
                    );
                });
                ui.end_row();
                focus_row_label(
                    ui,
                    "audio.monitor_device",
                    "Monitoring device",
                    focus.as_deref(),
                );
                device_picker(
                    ui,
                    "mondev",
                    "Monitoring device",
                    &mut a.monitor_device,
                    &self.outputs,
                );
                ui.end_row();
            });
        ui.label(
            RichText::new(
                "Desktop audio is captured with WASAPI loopback from the chosen output device.",
            )
            .font(theme::font_ui(theme::TYPE_MICRO))
            .color(theme::muted()),
        );
        self.goxlr_section(ui);
    }

    /// The GoXLR setup control: offers to add its channels when one is detected and not already
    /// configured, or to remove them when it's configured, so the feature only ever shows up on a
    /// PC that actually has a GoXLR plugged in.
    pub(in crate::settings_ui) fn goxlr_section(&mut self, ui: &mut egui::Ui) {
        let configured = self
            .draft
            .audio
            .extra_inputs
            .iter()
            .any(|e| e.group.as_deref() == Some("GoXLR"));
        if !configured && self.goxlr.is_none() {
            return;
        }
        section(ui, "GoXLR");
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = theme::SPACE_S;
            if self.goxlr.is_none() {
                ui.label(
                    RichText::new("not detected")
                        .font(theme::font_ui(theme::TYPE_MICRO))
                        .color(theme::muted()),
                );
            } else if let Some(d) = &self.goxlr {
                ui.label(
                    RichText::new(if d.mini {
                        "GoXLR Mini detected"
                    } else {
                        "GoXLR detected"
                    })
                    .font(theme::font_ui(theme::TYPE_MICRO))
                    .color(theme::muted()),
                );
            }
        });
        if configured {
            ui.label(
                RichText::new(
                    "Its channels are in the Audio Mixer as a collapsible \"GoXLR\" group.",
                )
                .font(theme::font_ui(theme::TYPE_MICRO))
                .color(theme::muted()),
            );
            if button(
                ui,
                "Remove GoXLR channels",
                Btn::Secondary,
                true,
                theme::control_height_compact(),
                None,
            ) {
                self.draft
                    .audio
                    .extra_inputs
                    .retain(|e| e.group.as_deref() != Some("GoXLR"));
            }
        } else if let Some(d) = self.goxlr.clone() {
            ui.label(RichText::new("Adds System, Game, Chat, Music, Sample and the Chat Mic as their own mixer channels, grouped together.").font(theme::font_ui(theme::TYPE_MICRO)).color(theme::muted()));
            if button(
                ui,
                "Set up my GoXLR",
                Btn::Secondary,
                true,
                theme::control_height_compact(),
                None,
            ) {
                let mut chans = ferrous_audio::goxlr::build_channels(&d);
                self.draft.audio.extra_inputs.append(&mut chans);
            }
        }
    }
}
