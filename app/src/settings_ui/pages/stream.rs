//! Settings UI stream page: streaming configuration.
//!
//! This file implements the stream settings page: stream configuration,
//! encoder settings, and stream health. Agents working on streaming UI
//! should read this first.

use super::*;
use crate::icons::Icon;
use crate::kit;
use theme::hue;

/// A service's colour, so places are told apart at a glance.
fn service_look(name: &str) -> (Icon, egui::Color32) {
    let low = name.to_lowercase();
    if low.contains("tiktok") {
        (Icon::Monitor, hue::pink())
    } else if low.contains("youtube") {
        (Icon::Play, theme::live())
    } else if low.contains("kick") {
        (Icon::Broadcast, hue::green())
    } else if low.contains("facebook") {
        (Icon::Broadcast, hue::blue())
    } else if low.contains("twitch") {
        (Icon::Broadcast, hue::violet())
    } else {
        (Icon::Broadcast, hue::teal())
    }
}

fn mbps(kbps: u32) -> String {
    format!("{:.1} Mbps", kbps as f32 / 1000.0)
}

impl SettingsWindow {
    /// What the stream is made for: the wide picture, the tall one or both. Recording follows it.
    pub(in crate::settings_ui) fn output_mode_control(
        &mut self,
        ui: &mut egui::Ui,
        focus: Option<&str>,
    ) {
        let short = output_needs_vertical(&self.draft);
        let what = if short {
            "This needs the vertical canvas, which is off".to_owned()
        } else {
            output_sentence(self.draft.output).to_owned()
        };
        let ink = if short { theme::warn() } else { theme::muted() };
        let sessions = output_consequence(&self.draft);
        let mut fix = false;
        row_with(ui, None, "output", "Picture", &what, ink, focus, |ui| {
            let now = OutputMode::ALL
                .iter()
                .position(|m| *m == self.draft.output)
                .unwrap_or(0);
            let labels = ["Landscape", "Vertical", "Both"];
            if let Some(i) = segments(ui, "output_mode", "Output mode", &labels, now) {
                self.draft.output = OutputMode::ALL[i];
            }
            if short {
                fix = kit::button(ui, None, "Turn it on").clicked();
            }
        })
        .on_hover_text(sessions);
        if fix {
            self.draft.video.vertical = Some((1080, 1920));
        }
    }

    fn preset_row(&mut self, ui: &mut egui::Ui, probe: &ProbeState) {
        let hardware = match probe {
            ProbeState::Done(p) => Some(p.working.iter().any(|info| info.vendor.is_hardware())),
            _ => None,
        };
        let chosen = self.preset_id.and_then(presets::find);
        let warning = chosen.and_then(|p| p.warning(&self.draft, hardware));
        let (what, ink) = match (&warning, chosen) {
            (Some(w), _) => (w.to_string(), theme::warn()),
            (None, Some(p)) => (p.summary.to_string(), theme::muted()),
            _ => (
                "Fills in the size, bitrate and keyframes a service asks for".into(),
                theme::muted(),
            ),
        };
        let mut new = None;
        row_with(
            ui,
            None,
            "",
            "Start from a preset",
            &what,
            ink,
            None,
            |ui| {
                let shown = chosen.map_or("Choose a preset", |p| p.name);
                pick(ui, "settings_preset", "Preset", shown, 240.0, |ui| {
                    for p in presets::all() {
                        let r = ui.selectable_label(self.preset_id == Some(p.id), p.name);
                        if r.on_hover_text(p.source).clicked() {
                            new = Some(p.id);
                        }
                    }
                });
            },
        );
        if let Some(id) = new {
            self.preset_id = Some(id);
            if let Some(p) = presets::find(id) {
                self.draft = p.applied(&self.draft);
            }
        }
    }

    pub(in crate::settings_ui) fn stream_tab(&mut self, ui: &mut egui::Ui, probe: &ProbeState) {
        let focus = self.pending_field_path();
        let focus = focus.as_deref();
        // A search for something of one place opens that place.
        if let Some(f) = focus {
            if f.starts_with("stream.")
                && !f.starts_with("stream.encoder")
                && !f.starts_with("stream.audio")
            {
                self.edit_place = Some(0);
            } else if let Some(n) = f.strip_prefix("destinations.") {
                let n = n.split('.').next().and_then(|n| n.parse::<usize>().ok());
                self.edit_place = n.map(|n| n + 1);
            }
        }
        title(ui, "Where you go live");
        let (cols, w) = grid(ui.available_width(), 236.0, 12.0);
        let cell = egui::vec2(w.min(340.0), 96.0);
        let n = self.draft.destinations.len() + 2;
        let v = &self.draft.video;
        let wide = format!("Landscape, {}p{}", v.output_height, v.fps);
        let tall = v.vertical.map_or("Vertical".into(), |(w, h)| {
            format!("Vertical, {w} \u{d7} {h}")
        });
        let shape = match self.draft.output {
            OutputMode::Vertical => tall.clone(),
            _ => wide.clone(),
        };
        let mut clicked = None;
        let mut add = None;
        for start in (0..n).step_by(cols) {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 12.0;
                for i in start..(start + cols).min(n) {
                    let open = self.edit_place == Some(i);
                    if i == 0 {
                        let s = &self.draft.stream;
                        let (name, foot) = if s.server.trim().is_empty() {
                            (
                                "No main service".to_owned(),
                                "Choose where to stream".to_owned(),
                            )
                        } else {
                            (s.service.clone(), mbps(s.encoder.bitrate_kbps))
                        };
                        if place(
                            ui,
                            cell,
                            service_look(&s.service),
                            &name,
                            &shape,
                            &foot,
                            None,
                            open,
                        ) {
                            clicked = Some(i);
                        }
                    } else if let Some(d) = self.draft.destinations.get_mut(i - 1) {
                        let v = d.canvas == Canvas::Vertical
                            || self.draft.output == OutputMode::Vertical;
                        let what = if v { &tall } else { &wide };
                        let foot = mbps(d.encoder.bitrate_kbps);
                        if place(
                            ui,
                            cell,
                            service_look(&d.name),
                            &d.name.clone(),
                            what,
                            &foot,
                            Some(&mut d.enabled),
                            open,
                        ) {
                            clicked = Some(i);
                        }
                    } else {
                        let size = egui::vec2(cell.x.min(200.0), cell.y);
                        egui::Popup::menu(&add_place(ui, size, "Add another")).show(|ui| {
                            if ui.button("Another service").clicked() {
                                add = Some(false);
                            }
                            if ui.button("TikTok LIVE (vertical)").clicked() {
                                add = Some(true);
                            }
                        });
                    }
                }
            });
            ui.add_space(theme::row_gap());
        }
        if let Some(i) = clicked {
            self.edit_place = if self.edit_place == Some(i) {
                None
            } else {
                Some(i)
            };
        }
        if let Some(tiktok) = add {
            let new = if tiktok {
                let enc = match probe {
                    ProbeState::Done(p) => ferrous_encode::autoconfig::pick_encoder(
                        &p.working,
                        ferrous_encode::autoconfig::Goal::Streaming,
                    )
                    .map_or("libx264", |e| e.name),
                    _ => "libx264",
                };
                self.draft.video.vertical.get_or_insert((1080, 1920));
                ferrous_core::StreamDestination::tiktok(enc)
            } else {
                ferrous_core::StreamDestination {
                    name: format!("Destination {}", self.draft.destinations.len() + 1),
                    ..Default::default()
                }
            };
            self.draft.destinations.push(new);
            self.edit_place = Some(self.draft.destinations.len());
        }
        match self.edit_place {
            Some(0) => self.main_service(ui, focus),
            Some(i) => self.destination(ui, i - 1, probe, focus),
            None => {}
        }

        title(ui, "What you send");
        card(ui, |ui| {
            self.output_mode_control(ui, focus);
            self.preset_row(ui, probe);
        });
        title(ui, "Picture quality");
        let s = &mut self.draft.stream;
        encoder_editor(
            ui,
            "stream_enc",
            "stream.encoder",
            &mut s.encoder,
            probe,
            focus,
        );
        title(ui, "Sound");
        card(ui, |ui| {
            row(
                ui,
                "stream.audio_track",
                "Track",
                "What your viewers hear",
                focus,
                |ui| {
                    track_pick(ui, "strack", "Stream audio track", &mut s.audio_track);
                },
            );
            row(
                ui,
                "stream.audio_bitrate_kbps",
                "Sound quality",
                "160 kbps is plenty for streaming",
                focus,
                |ui| {
                    number(
                        ui,
                        "Stream audio bitrate",
                        &mut s.audio_bitrate_kbps,
                        64..=320,
                        "kbps",
                    );
                },
            );
        });
    }

    /// The main service's own settings, under its card.
    fn main_service(&mut self, ui: &mut egui::Ui, focus: Option<&str>) {
        let s = &mut self.draft.stream;
        ui.add_space(theme::SPACE_XS);
        card(ui, |ui| {
            row(ui, "stream.service", "Service", "", focus, |ui| {
                pick(
                    ui,
                    "service",
                    "Stream service",
                    &s.service.clone(),
                    280.0,
                    |ui| {
                        for (name, url) in STREAM_SERVICES {
                            if ui.selectable_label(s.service == *name, *name).clicked() {
                                s.service = name.to_string();
                                if !url.is_empty() {
                                    s.server = url.to_string();
                                }
                            }
                        }
                    },
                );
            });
            let what = "RTMP, SRT and WHIP addresses work. Empty streams only to the other places";
            row(ui, "stream.server", "Server", what, focus, |ui| {
                text(ui, "Stream server", &mut s.server, "rtmps://", 340.0, false);
            });
            let what = "Copy it from the service's creator page. Keep it to yourself";
            row(ui, "stream.key", "Stream key", what, focus, |ui| {
                show_button(ui, &mut self.show_key, "Show stream key");
                text(ui, "Stream key", &mut s.key, "", 260.0, !self.show_key);
            });
        });
    }

    /// Another place's settings, under its card.
    fn destination(
        &mut self,
        ui: &mut egui::Ui,
        i: usize,
        probe: &ProbeState,
        focus: Option<&str>,
    ) {
        let mode = self.draft.output;
        let tall = self.draft.video.vertical.is_some();
        let Some(d) = self.draft.destinations.get_mut(i) else {
            self.edit_place = None;
            return;
        };
        let at = |f: &str| format!("destinations.{i}.{f}");
        let named = |what: &str| format!("Destination {} {what}", i + 1);
        let mut remove = false;
        ui.add_space(theme::SPACE_XS);
        ui.push_id(("dest", i), |ui| {
            card(ui, |ui| {
                row(ui, &at("name"), "Name", "", focus, |ui| {
                    remove = kit::icon_button(ui, Icon::Trash, &format!("Remove destination {}", i + 1)).clicked();
                    text(ui, &named("name"), &mut d.name, "", 240.0, false);
                });
                if mode != OutputMode::Vertical && tall {
                    row(ui, &at("canvas"), "Picture", "", focus, |ui| {
                        let now = usize::from(d.canvas == Canvas::Vertical);
                        if let Some(c) = segments(ui, "canvas", &named("canvas"), &["Landscape", "Vertical"], now) {
                            d.canvas = if c == 1 { Canvas::Vertical } else { Canvas::Main };
                        }
                    });
                } else if d.canvas == Canvas::Vertical && !tall {
                    kit::trouble(ui, "This place wants the vertical picture. Turn on the vertical canvas on the Video page.");
                }
                let what = "For services that give you a new key every time, like TikTok";
                flag(ui, &at("ask_each_time"), "Ask for the server and key each time", what, focus, &mut d.ask_each_time);
                if !d.ask_each_time {
                    row(ui, &at("server"), "Server", "", focus, |ui| {
                        text(ui, &named("server"), &mut d.server, "rtmps://", 340.0, false);
                    });
                    row(ui, &at("key"), "Stream key", "", focus, |ui| {
                        show_button(ui, &mut self.show_key, &named("show stream key"));
                        text(ui, &named("stream key"), &mut d.key, "", 260.0, !self.show_key);
                    });
                }
                row(ui, &at("output_width"), "Size", "0 is the canvas's own size", focus, |ui| {
                    size(ui, &named("output"), &mut d.output_width, &mut d.output_height, (7680, 7680), 0);
                });
                row(ui, &at("audio_bitrate_kbps"), "Sound quality", "", focus, |ui| {
                    number(ui, &named("audio bitrate"), &mut d.audio_bitrate_kbps, 64..=320, "kbps");
                });
            });
            encoder_editor(ui, &format!("dest_enc{i}"), &at("encoder"), &mut d.encoder, probe, focus);
        });
        if remove {
            self.draft.destinations.remove(i);
            self.edit_place = None;
        }
    }

    /// Recording has no picture choice of its own; this says what it follows and where to change it.
    pub(in crate::settings_ui) fn recording_follows(&mut self, ui: &mut egui::Ui) {
        let what = match self.draft.output {
            OutputMode::Landscape => "One wide file, the same picture as your stream",
            OutputMode::Vertical => "One tall file, the same picture as your stream",
            OutputMode::Both => "Two files: the wide one and the tall one",
        };
        let mut go = false;
        row(ui, "", "Picture", what, None, |ui| {
            go = kit::button(ui, None, "Change on the Stream page").clicked();
        });
        if go {
            self.tab = Tab::Stream;
            self.search.clear();
        }
    }
}

/// One of the six audio tracks.
pub(in crate::settings_ui) fn track_pick(
    ui: &mut egui::Ui,
    id: &str,
    name: &str,
    track: &mut usize,
) {
    pick(
        ui,
        id,
        name,
        &format!("Track {}", *track + 1),
        130.0,
        |ui| {
            for t in 0..6 {
                ui.selectable_value(track, t, format!("Track {}", t + 1));
            }
        },
    );
}

/// Shows or hides something secret.
pub(in crate::settings_ui) fn show_button(ui: &mut egui::Ui, shown: &mut bool, name: &str) {
    let (icon, words) = if *shown {
        (Icon::EyeOff, "Hide")
    } else {
        (Icon::Eye, "Show")
    };
    if kit::button(ui, Some(icon), words)
        .accessible_name(name)
        .clicked()
    {
        *shown = !*shown;
    }
}
