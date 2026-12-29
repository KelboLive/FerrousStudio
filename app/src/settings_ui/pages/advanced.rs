//! The Advanced settings tab: remote control and encoder re-probing.

use super::*;
use crate::icons::Icon;
use crate::kit;

impl SettingsWindow {
    /// Returns whether the encoders should be tested again.
    pub(in crate::settings_ui) fn advanced_tab(
        &mut self,
        ui: &mut egui::Ui,
        probe: &ProbeState,
    ) -> bool {
        let focus = self.pending_field_path();
        let focus = focus.as_deref();
        let mut again = false;
        title(ui, "Remote control");
        let r = &mut self.draft.remote;
        card(ui, |ui| {
            let what = "Works with Stream Deck, Touch Portal, Streamer.bot, TikFinity and anything made for OBS";
            flag(
                ui,
                "remote.enabled",
                "Let apps control Ferrous Studio",
                what,
                focus,
                &mut r.enabled,
            );
            let what = if r.allow_network {
                "Any PC on your network with the password"
            } else {
                "Off: only apps on this PC can connect"
            };
            flag(
                ui,
                "remote.allow_network",
                "Also from other PCs",
                what,
                focus,
                &mut r.allow_network,
            );
            let missing = r.enabled && r.allow_network && r.password.is_empty();
            let (what, ink) = if missing {
                ("Set one: other PCs can't connect without it", theme::warn())
            } else {
                ("", theme::muted())
            };
            row_with(
                ui,
                None,
                "remote.password",
                "Password",
                what,
                ink,
                focus,
                |ui| {
                    super::stream::show_button(ui, &mut self.show_key, "Show remote password");
                    text(
                        ui,
                        "Remote password",
                        &mut r.password,
                        "",
                        200.0,
                        !self.show_key,
                    );
                },
            );
            row(
                ui,
                "remote.port",
                "Port",
                "4455 is what apps made for OBS look for",
                focus,
                |ui| {
                    number(ui, "Remote port", &mut r.port, 1024..=65535, "");
                },
            );
        });

        title(ui, "Encoders on this PC");
        card(ui, |ui| match probe {
            ProbeState::Running => {
                row(
                    ui,
                    "encoders",
                    "Testing them now",
                    "Each one encodes a short clip",
                    focus,
                    |ui| {
                        ui.spinner();
                    },
                );
            }
            ProbeState::Failed(e) => {
                row_with(
                    ui,
                    None,
                    "encoders",
                    "The test didn't run",
                    e,
                    theme::warn(),
                    focus,
                    |ui| {
                        again = kit::button(ui, Some(Icon::Redo), "Test again").clicked();
                    },
                );
            }
            ProbeState::Done(p) => {
                for e in &p.working {
                    let what = if e.vendor.is_hardware() {
                        "On the graphics card"
                    } else {
                        "On the processor"
                    };
                    row(ui, "", &e.display_name(), what, None, |ui| {
                        verdict(ui, true)
                    });
                }
                for (e, why) in &p.failed {
                    let short = if e.vendor.is_hardware() {
                        "Not on this graphics card, or its driver is too old"
                    } else {
                        "Didn't pass the test"
                    };
                    row(ui, "", &e.display_name(), short, None, |ui| {
                        verdict(ui, false)
                    })
                    .on_hover_text(why);
                }
                let known = |n: &str| {
                    p.working.iter().any(|w| w.name == n) || p.failed.iter().any(|f| f.0.name == n)
                };
                let missing: Vec<_> = catalog::ENCODERS
                    .iter()
                    .filter(|e| !known(e.name))
                    .map(|e| e.name)
                    .collect();
                let what = if missing.is_empty() {
                    String::new()
                } else {
                    format!("Not in this FFmpeg: {}", missing.join(", "))
                };
                row(
                    ui,
                    "encoders",
                    "New graphics card or driver?",
                    &what,
                    focus,
                    |ui| {
                        again = kit::button(ui, Some(Icon::Redo), "Test again").clicked();
                    },
                );
            }
        });

        title(ui, "Files");
        card(ui, |ui| {
            let version = match probe {
                ProbeState::Done(p) => p.ffmpeg_version.clone(),
                _ => "Writes recordings and sends streams".into(),
            };
            row(ui, "ffmpeg_path", "FFmpeg", &version, focus, |ui| {
                if kit::button(ui, Some(Icon::Folder), "Browse").clicked() {
                    if let Some(f) = rfd::FileDialog::new()
                        .add_filter("ffmpeg", &["exe"])
                        .pick_file()
                    {
                        self.draft.ffmpeg_path = f.display().to_string();
                    }
                }
                text(
                    ui,
                    "FFmpeg path",
                    &mut self.draft.ffmpeg_path,
                    "Built in",
                    260.0,
                    false,
                );
            });
            let plugins = ferrous_plugins::list();
            let what = if plugins.is_empty() {
                "None yet. Put them in %APPDATA%\\Ferrous Studio\\plugins".to_owned()
            } else {
                plugins
                    .iter()
                    .map(|p| p.1.clone())
                    .collect::<Vec<_>>()
                    .join(", ")
            };
            row(ui, "", "Plugins", &what, None, |ui| {
                ui.label(plugins.len().to_string());
            });
        });
        again
    }
}

fn verdict(ui: &mut egui::Ui, works: bool) {
    let (icon, words, ink) = if works {
        (Icon::Check, "Working", theme::ok())
    } else {
        (Icon::Minus, "Not available", theme::muted())
    };
    let words = format!("{}  {words}", icon.glyph());
    ui.label(
        RichText::new(words)
            .font(theme::font_display(theme::TYPE_BODY))
            .color(ink),
    );
}
