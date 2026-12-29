//! The Audio settings tab: microphone and desktop device selection and levels.

use super::*;
use crate::icons::Icon;
use crate::kit;

impl SettingsWindow {
    pub(in crate::settings_ui) fn audio_tab(&mut self, ui: &mut egui::Ui) {
        let focus = self.pending_field_path();
        let focus = focus.as_deref();
        let [mic, desktop] = self.levels;
        title(ui, "Your devices");
        let a = &mut self.draft.audio;
        card(ui, |ui| {
            device_row(
                ui,
                (Icon::Mic, theme::hue::cyan()),
                ("audio.mic_device", "Microphone", "Your voice"),
                focus,
                &mut a.mic_device,
                &self.inputs,
                Some((&mut a.mic_enabled, mic)),
            );
            device_row(
                ui,
                (Icon::Desktop, theme::hue::blue()),
                (
                    "audio.desktop_device",
                    "Desktop audio",
                    "Everything you hear from this PC",
                ),
                focus,
                &mut a.desktop_device,
                &self.outputs,
                Some((&mut a.desktop_enabled, desktop)),
            );
        });
        title(ui, "Listening");
        card(ui, |ui| {
            device_row(
                ui,
                (Icon::Headphones, theme::hue::violet()),
                (
                    "audio.monitor_device",
                    "Hear yourself through",
                    "Used by the headphone buttons in the mixer",
                ),
                focus,
                &mut a.monitor_device,
                &self.outputs,
                None,
            );
        });
        self.goxlr_section(ui);
    }

    /// Offers to add a GoXLR's channels when one is plugged in, or to remove them once they are in,
    /// so nobody without one ever sees it.
    pub(in crate::settings_ui) fn goxlr_section(&mut self, ui: &mut egui::Ui) {
        let ours = |e: &ferrous_core::ExtraAudioInput| e.group.as_deref() == Some("GoXLR");
        let added = self.draft.audio.extra_inputs.iter().any(ours);
        if !added && self.goxlr.is_none() {
            return;
        }
        title(ui, "GoXLR");
        card(ui, |ui| {
            let name = match &self.goxlr {
                Some(d) if d.mini => "GoXLR Mini connected",
                Some(_) => "GoXLR connected",
                None => "GoXLR not connected",
            };
            let what = if added {
                "Its channels are in the Audio Mixer, in a group called GoXLR"
            } else {
                "Adds System, Game, Chat, Music and Sample to the mixer, and uses its Chat Mic as your microphone"
            };
            row(ui, "audio.extra_inputs", name, what, None, |ui| {
                if added {
                    if kit::button(ui, None, "Remove its channels").clicked() {
                        self.draft.audio.extra_inputs.retain(|e| !ours(e));
                    }
                } else if let Some(d) = &self.goxlr {
                    if kit::button(ui, Some(Icon::Plus), "Set up my GoXLR").clicked() {
                        let mut chans = ferrous_audio::goxlr::build_channels(d);
                        self.draft.audio.extra_inputs.append(&mut chans);
                        // A microphone the user picked themselves stays.
                        if self.draft.audio.mic_device.is_none() {
                            self.draft.audio.mic_device.clone_from(&d.mic);
                        }
                    }
                }
            });
        });
    }
}

/// A device: which one, how loud it is right now, and whether it is used.
fn device_row(
    ui: &mut egui::Ui,
    look: (Icon, egui::Color32),
    (path, name, what): (&str, &str, &str),
    focus: Option<&str>,
    device: &mut Option<String>,
    all: &[String],
    live: Option<(&mut bool, Option<f32>)>,
) {
    let on = live.as_ref().is_none_or(|l| *l.0);
    let look = if on {
        look
    } else {
        (look.0, theme::hue::grey())
    };
    row_with(
        ui,
        Some(look),
        path,
        name,
        what,
        theme::muted(),
        focus,
        |ui| {
            if let Some((on, level)) = live {
                kit::toggle(ui, on, &format!("{name} enabled"));
                if let Some(level) = level.filter(|_| ui.available_width() > 420.0) {
                    let (r, _) =
                        ui.allocate_exact_size(egui::vec2(120.0, 8.0), egui::Sense::hover());
                    let p = ui.painter();
                    p.rect_filled(r, 4.0, theme::well());
                    let level = level.clamp(0.0, 1.0);
                    if *on && level > 0.02 {
                        let fill = r.with_max_x(r.left() + r.width() * level);
                        p.rect_filled(fill, 4.0, crate::mixer::meter_colour(level));
                    }
                    ui.ctx().request_repaint_after(Duration::from_millis(50));
                }
            }
            let shown = device.clone().unwrap_or_else(|| "Default".into());
            let width = (ui.available_width() - 190.0).clamp(140.0, 300.0);
            pick(ui, path, &format!("{name} device"), &shown, width, |ui| {
                ui.selectable_value(device, None, "Default");
                for d in all {
                    ui.selectable_value(device, Some(d.clone()), d);
                }
            });
        },
    );
}
