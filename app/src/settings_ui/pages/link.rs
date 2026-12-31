//! The Ferrous Link settings tab: outputs that send this PC's picture and sound to another PC.

use super::*;
use crate::icons::Icon;
use crate::kit;
use ferrous_core::{LinkCodec, LinkSourceTarget};
use theme::hue;

impl SettingsWindow {
    pub(in crate::settings_ui) fn link_tab(&mut self, ui: &mut egui::Ui, probe: &ProbeState) {
        let focus = self.pending_field_path();
        let focus = focus.as_deref();
        if let Some(n) = focus.and_then(|f| f.strip_prefix("links.")) {
            self.edit_link = n.split('.').next().and_then(|n| n.parse().ok());
        }
        kit::note(ui, "Send this PC's picture and sound to another PC with Ferrous Studio, like a gaming PC to a streaming PC. On the other PC, add a Ferrous Link source.");
        title(ui, "Outputs from this PC");
        let (cols, w) = grid(ui.available_width(), 260.0, 12.0);
        let cell = egui::vec2(w.min(360.0), 96.0);
        let n = self.draft.links.len() + 1;
        let mut clicked = None;
        let mut add = false;
        for start in (0..n).step_by(cols) {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 12.0;
                for i in start..(start + cols).min(n) {
                    let Some(l) = self.draft.links.get_mut(i) else {
                        let size = egui::vec2(cell.x.min(200.0), cell.y);
                        add = add_place(ui, size, "Add an output").clicked();
                        continue;
                    };
                    let what = match &l.target {
                        LinkSourceTarget::Program => "Your whole picture".to_owned(),
                        LinkSourceTarget::Scene { name } => format!("The scene {name}"),
                        LinkSourceTarget::Source { name } => format!("The source {name}"),
                    };
                    let running = self.link_ports.iter().any(|(n, _)| *n == l.name);
                    let foot = match (l.enabled, running, l.pin.is_empty()) {
                        (false, ..) => "",
                        (_, false, _) => "Starts when you press Apply",
                        (.., true) => "Running, open to your network",
                        _ => "Running, encrypted",
                    };
                    let open = self.edit_link == Some(i);
                    let name = l.name.clone();
                    if place(
                        ui,
                        cell,
                        (Icon::Broadcast, hue::teal()),
                        &name,
                        &what,
                        foot,
                        Some(&mut l.enabled),
                        open,
                    ) {
                        clicked = Some(i);
                    }
                }
            });
            ui.add_space(theme::row_gap());
        }
        if let Some(i) = clicked {
            self.edit_link = if self.edit_link == Some(i) {
                None
            } else {
                Some(i)
            };
        }
        if add {
            self.draft.links.push(ferrous_core::LinkOutputSettings {
                enabled: true,
                name: format!("Ferrous Link {n}"),
                ..Default::default()
            });
            self.edit_link = Some(n - 1);
        }
        if let Some(i) = self.edit_link {
            self.link_editor(ui, i, probe, focus);
        }
    }

    fn link_editor(
        &mut self,
        ui: &mut egui::Ui,
        i: usize,
        probe: &ProbeState,
        focus: Option<&str>,
    ) {
        let scenes = self.scenes.clone();
        let hw: Vec<String> = match probe {
            ProbeState::Done(p) => p
                .working
                .iter()
                .filter(|e| e.codec != ferrous_encode::Codec::Av1)
                .map(|e| e.name.to_string())
                .collect(),
            _ => vec!["libx264".into()],
        };
        let Some(l) = self.draft.links.get_mut(i) else {
            self.edit_link = None;
            return;
        };
        let port = self
            .link_ports
            .iter()
            .find(|(n, _)| *n == l.name)
            .map(|p| p.1);
        let at = |f: &str| format!("links.{i}.{f}");
        let named = |what: &str| format!("Ferrous Link {} {what}", i + 1);
        let mut remove = false;
        ui.push_id(("link", i), |ui| {
            ui.add_space(theme::SPACE_XS);
            card(ui, |ui| {
                row(ui, &at("name"), "Name", "What the other PC sees", focus, |ui| {
                    remove = kit::icon_button(ui, Icon::Trash, &format!("Remove Ferrous Link output {}", i + 1)).clicked();
                    text(ui, &named("name"), &mut l.name, "", 240.0, false);
                });
                row(ui, &at("target"), "What to send", "", focus, |ui| {
                    let shown = match &l.target {
                        LinkSourceTarget::Program => "Your whole picture".to_owned(),
                        LinkSourceTarget::Scene { name } => format!("Scene: {name}"),
                        LinkSourceTarget::Source { name } => format!("Source: {name}"),
                    };
                    pick(ui, "tgt", &named("source"), &shown, 260.0, |ui| {
                        ui.selectable_value(&mut l.target, LinkSourceTarget::Program, "Your whole picture");
                        for (n, items) in &scenes {
                            ui.selectable_value(&mut l.target, LinkSourceTarget::Scene { name: n.clone() }, format!("Scene: {n}"));
                            for it in items {
                                ui.selectable_value(&mut l.target, LinkSourceTarget::Source { name: it.clone() }, format!("    Source: {it}"));
                            }
                        }
                    });
                });
                let (kind, what) = match &l.codec {
                    LinkCodec::Jpeg { .. } => (0, "For a wired network: 150 to 600 Mbps at 1080p to 1440p"),
                    LinkCodec::Hardware { .. } => (1, "For Wi-Fi or slower networks. Adds a few frames of delay"),
                    LinkCodec::Lossless => (2, "Exact, with transparency. For overlays: full-screen motion needs several Gbps"),
                };
                row(ui, &at("codec"), "Picture", what, focus, |ui| {
                    let labels = ["Lowest delay", "Least network", "Lossless"];
                    match segments(ui, "codec", &named("picture"), &labels, kind).filter(|k| *k != kind) {
                        Some(0) => l.codec = LinkCodec::Jpeg { quality: 88, full_chroma: false },
                        Some(1) => {
                            let encoder = hw.first().cloned().unwrap_or("libx264".into());
                            l.codec = LinkCodec::Hardware { encoder, bitrate_kbps: 20_000, preset: 6 };
                        }
                        Some(_) => l.codec = LinkCodec::Lossless,
                        None => {}
                    }
                });
                match &mut l.codec {
                    LinkCodec::Jpeg { quality, full_chroma } => {
                        row(ui, "", "Quality", "", None, |ui| {
                            kit::slider_inline(ui, &named("JPEG quality"), quality, 30..=100, 30..=100, kit::Unit::plain(0));
                        });
                        let what = "Sharper colored text and thin lines, for about twice the processor work";
                        flag(ui, "", "Full color detail", what, None, full_chroma);
                    }
                    LinkCodec::Hardware { encoder, bitrate_kbps, preset } => {
                        row(ui, "", "Encoder", "", None, |ui| {
                            pick(ui, "lenc", &named("hardware encoder"), &encoder.clone(), 220.0, |ui| {
                                for e in &hw {
                                    ui.selectable_value(encoder, e.clone(), e);
                                }
                            });
                        });
                        row(ui, "", "Bitrate", "20 to 50 Mbps looks near perfect at 1080p", None, |ui| {
                            let mbps = kit::Unit { scale: 0.001, decimals: 0, suffix: " Mbps" };
                            kit::slider_inline(ui, &named("hardware bitrate"), bitrate_kbps, 1000..=200_000, 5000..=100_000, mbps);
                        });
                        if encoder.contains("nvenc") {
                            let what = "Higher is cleaner, with more work for the graphics card. P5 suits gaming";
                            row(ui, "", "Effort", what, None, |ui| {
                                let name = |p: u8| match p {
                                    1 => "P1, fastest".to_owned(),
                                    5 => "P5, for gaming".to_owned(),
                                    6 => "P6, recommended".to_owned(),
                                    7 => "P7, best".to_owned(),
                                    p => format!("P{p}"),
                                };
                                pick(ui, "lpreset", &named("preset"), &name(*preset), 180.0, |ui| {
                                    for p in 1..=7 {
                                        ui.selectable_value(preset, p, name(p));
                                    }
                                });
                            });
                        }
                    }
                    LinkCodec::Lossless => {}
                }
                row(ui, &at("width"), "Size", "0 is the canvas's own size", focus, |ui| {
                    size(ui, &named("size"), &mut l.width, &mut l.height, (7680, 4320), 0);
                });
                row(ui, &at("fps"), "Frame rate", "0 is the canvas's own", focus, |ui| {
                    number(ui, &named("frame rate"), &mut l.fps, 0..=240, "fps");
                });
                row(ui, &at("audio"), "Sound", "", focus, |ui| {
                    kit::toggle(ui, &mut l.audio, &named("sound"));
                    if l.audio {
                        super::stream::track_pick(ui, "ltrack", &named("audio track"), &mut l.audio_track);
                    }
                });
                let what = if l.pin.is_empty() {
                    "None: anyone on your network can watch"
                } else {
                    "Encrypted. The other PC needs this to watch"
                };
                row(ui, &at("pin"), "Pairing PIN", what, focus, |ui| {
                    if kit::button(ui, Some(Icon::Redo), "New PIN").clicked() {
                        use std::hash::{BuildHasher, Hasher};
                        // Seeded by the system's own randomness, a new one each time.
                        let n = std::collections::hash_map::RandomState::new().build_hasher().finish();
                        l.pin = format!("{:06}", n % 1_000_000);
                    }
                    text(ui, &named("pairing PIN"), &mut l.pin, "none", 120.0, false);
                });
                row(ui, &at("port"), "Port", "0 picks a free one by itself", focus, |ui| {
                    number(ui, &named("port"), &mut l.port, 0..=65535, "");
                });
            });
            if let Some(port) = port {
                title(ui, "On the other PC");
                card(ui, |ui| {
                    row(ui, "", "Pick it by name", "It shows up by itself in the Ferrous Link source", None, |ui| {
                        ui.label(RichText::new(&l.name).font(theme::font_display(theme::TYPE_BODY)));
                    });
                    for (adapter, ip, virt) in ferrous_link::discovery::local_addresses() {
                        let what = if virt { "Virtual, usually not this one" } else { "Or type this address" };
                        let address = format!("{ip}:{port}");
                        row(ui, "", &adapter, what, None, |ui| {
                            if kit::button(ui, Some(Icon::Copy), "Copy").clicked() {
                                ui.ctx().copy_text(address.clone());
                            }
                            ui.label(&address);
                        });
                    }
                });
            }
        });
        if remove {
            self.draft.links.remove(i);
            self.edit_link = None;
        }
    }
}
