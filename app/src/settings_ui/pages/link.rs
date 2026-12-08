// Moved verbatim from settings_ui.rs (APP-SPLIT-PLAN-2, commit 2).
use super::*;

impl SettingsWindow {
    pub(in crate::settings_ui) fn link_tab(&mut self, ui: &mut egui::Ui, probe: &ProbeState) {
        use ferrous_core::{LinkCodec, LinkSourceTarget};
        let link_ports = self.link_ports.clone();
        ui.label(RichText::new("Send this PC's video and audio to another Ferrous Studio on your network (e.g. gaming PC → streaming PC). Receivers add an \"Ferrous Link\" source.").font(theme::font_ui(theme::TYPE_MICRO)).color(theme::muted()));
        ui.label(RichText::new("CPU placement for all of Ferrous is in Settings → Video → Advanced rendering (X3D CPUs).").font(theme::font_ui(theme::TYPE_MICRO)).color(theme::muted()));
        ui.label(RichText::new("The hardware codec holds an unchanged picture instead of re-encoding it, so a static scene costs almost no GPU.").font(theme::font_ui(theme::TYPE_MICRO)).color(theme::muted()));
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
        let mut remove = None;
        for (i, l) in self.draft.links.iter_mut().enumerate() {
            ui.push_id(("link", i), |ui| {
                crate::theme::card().show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = theme::SPACE_S;
                        ui.checkbox(&mut l.enabled, "")
                            .accessible_name(format!("Ferrous Link {} enabled", i + 1));
                        ui.add(egui::TextEdit::singleline(&mut l.name).desired_width(180.0))
                            .accessible_name(format!("Ferrous Link {} name", i + 1));
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if icon_button(
                                ui,
                                "✖",
                                &format!("Remove Ferrous Link output {}", i + 1),
                                true,
                            ) {
                                remove = Some(i);
                            }
                        });
                    });
                    egui::Grid::new("lg").num_columns(2).spacing([theme::SPACE_L, theme::SPACE_S]).show(ui, |ui| {
                        label_cell(ui, "Send");
                        let label = match &l.target {
                            LinkSourceTarget::Program => "Program output".to_string(),
                            LinkSourceTarget::Scene { name } => format!("Scene: {name}"),
                            LinkSourceTarget::Source { name } => format!("Source: {name}"),
                        };
                        ComboBox::from_id_salt("tgt").selected_text(label).width(240.0).show_ui(ui, |ui| {
                            ui.selectable_value(&mut l.target, LinkSourceTarget::Program, "Program output");
                            for (n, items) in &scenes {
                                ui.selectable_value(&mut l.target, LinkSourceTarget::Scene { name: n.clone() }, format!("Scene: {n}"));
                                for it in items {
                                    ui.selectable_value(&mut l.target, LinkSourceTarget::Source { name: it.clone() }, format!("    Source: {it}"));
                                }
                            }
                        }).response.accessible_name(format!("Ferrous Link {} source", i + 1));
                        ui.end_row();
                        label_cell(ui, "Codec");
                        ui.horizontal(|ui| {
                            let is = |c: &LinkCodec, k: u8| matches!((c, k), (LinkCodec::Jpeg { .. }, 0) | (LinkCodec::Lossless, 1) | (LinkCodec::Hardware { .. }, 2));
                            if ui.selectable_label(is(&l.codec, 0), "JPEG (lowest latency)").clicked() && !is(&l.codec, 0) {
                                l.codec = LinkCodec::Jpeg { quality: 92, full_chroma: false };
                            }
                            if ui.selectable_label(is(&l.codec, 1), "Lossless + alpha").clicked() {
                                l.codec = LinkCodec::Lossless;
                            }
                            if ui.selectable_label(is(&l.codec, 2), "Hardware (lowest bandwidth)").clicked() && !is(&l.codec, 2) {
                                l.codec = LinkCodec::Hardware { encoder: hw.first().cloned().unwrap_or("libx264".into()), bitrate_kbps: 20_000, preset: 6 };
                            }
                        });
                        ui.end_row();
                        match &mut l.codec {
                            LinkCodec::Jpeg { quality, full_chroma } => {
                                label_cell(ui, "Quality");
                                ui.horizontal(|ui| {
                                    ui.add(egui::Slider::new(quality, 30..=100))
                                        .accessible_name(format!(
                                            "Ferrous Link {} JPEG quality",
                                            i + 1
                                        ));
                                    ui.checkbox(full_chroma, "Full colour detail")
                                        .accessible_name(format!(
                                            "Ferrous Link {} full colour detail",
                                            i + 1
                                        ))
                                        .on_hover_text(
                                        "Keeps colour at full resolution (4:4:4): sharper coloured text, HUD and thin lines, but about twice the CPU work and more bandwidth. Off sends colour at quarter resolution, like obs-teleport.",
                                    );
                                });
                                ui.end_row();
                                hint_row_wrapped(
                                    ui,
                                    "Recommended on a wired network: works like obs-teleport \
                                     (whole-frame JPEG on several cores, paced playback). Needs \
                                     roughly 150–600 Mbps at 1080p–1440p60. Auto CPU placement keeps \
                                     the workers off the X3D cores; on Wi-Fi, use Hardware.",
                                );
                            }
                            LinkCodec::Hardware { encoder, bitrate_kbps, preset } => {
                                label_cell(ui, "Encoder");
                                ui.horizontal(|ui| {
                                    ComboBox::from_id_salt("lenc").selected_text(encoder.clone()).show_ui(ui, |ui| {
                                        for e in &hw {
                                            ui.selectable_value(encoder, e.clone(), e);
                                        }
                                    }).response.accessible_name(format!("Ferrous Link {} hardware encoder", i + 1));
                                    ui.add(DragValue::new(bitrate_kbps).range(1000..=200_000).speed(100).suffix(" kbps"))
                                        .accessible_name(format!("Ferrous Link {} hardware bitrate", i + 1));
                                });
                                ui.end_row();
                                label_cell(ui, "Preset");
                                ui.horizontal(|ui| {
                                    ui.add_enabled_ui(encoder.contains("nvenc"), |ui| {
                                        pub(in crate::settings_ui) const NAMES: [&str; 7] = ["P1 (fastest)", "P2", "P3", "P4 (balanced)", "P5", "P6 (recommended)", "P7 (best quality)"];
                                        let current = NAMES[(*preset).clamp(1, 7) as usize - 1];
                                        ComboBox::from_id_salt("lpreset").selected_text(current).show_ui(ui, |ui| {
                                            for (i, n) in NAMES.iter().enumerate() {
                                                ui.selectable_value(preset, i as u8 + 1, *n);
                                            }
                                        }).response.accessible_name(format!("Ferrous Link {} preset", i + 1));
                                    })
                                    .response
                                    .on_hover_text("NVENC quality preset. Higher = cleaner detail at the same bitrate, but more GPU work per frame. P5 is the usual gaming sweet spot; P7 is for recordings.");
                                    if button(
                                        ui,
                                        "Gaming",
                                        Btn::Ghost,
                                        true,
                                        theme::control_height_compact(),
                                        Some("P5 and 40 Mbps: much less encode work, still excellent at 1440p60."),
                                    ) {
                                        *preset = 5;
                                        *bitrate_kbps = 40_000;
                                    }
                                });
                                ui.end_row();
                                hint_row_wrapped(
                                    ui,
                                    "For Wi-Fi or slower networks: GPU encode on this PC, GPU \
                                     decode on the receiver. 20,000–50,000 kbps looks near-lossless \
                                     at 1080p60; adds a few frames of latency. An unchanged picture \
                                     is held, not re-encoded.",
                                );
                            }
                            LinkCodec::Lossless => {
                                hint_row_wrapped(
                                    ui,
                                    "Exact pixels and transparency, for overlays and mostly-static \
                                     content. Full-screen motion at 1080p60 needs multiple Gbps.",
                                );
                            }
                        }
                        label_cell(ui, "Size / FPS");
                        ui.horizontal(|ui| {
                            ui.add(DragValue::new(&mut l.width).range(0..=7680).prefix("w "))
                                .accessible_name(format!("Ferrous Link {} width", i + 1));
                            ui.add(DragValue::new(&mut l.height).range(0..=4320).prefix("h "))
                                .accessible_name(format!("Ferrous Link {} height", i + 1));
                            ui.add(DragValue::new(&mut l.fps).range(0..=240).prefix("fps "))
                                .accessible_name(format!("Ferrous Link {} frame rate", i + 1));
                            ui.label(RichText::new("0 = same as canvas").font(theme::font_ui(theme::TYPE_MICRO)).color(theme::muted()));
                        });
                        ui.end_row();
                        label_cell(ui, "Audio");
                        ui.horizontal(|ui| {
                            crate::widgets::tip(ui.checkbox(&mut l.audio, "Send audio from"), "Send audio from");
                            ComboBox::from_id_salt("ltrack").selected_text(format!("Track {}", l.audio_track + 1)).show_ui(ui, |ui| {
                                for t in 0..6 {
                                    ui.selectable_value(&mut l.audio_track, t, format!("Track {}", t + 1));
                                }
                            }).response.accessible_name(format!("Ferrous Link {} audio track", i + 1));
                        });
                        ui.end_row();
                        label_cell(ui, "Pairing PIN");
                        ui.horizontal(|ui| {
                            ui.add(egui::TextEdit::singleline(&mut l.pin).desired_width(90.0).hint_text("none"))
                                .accessible_name(format!("Ferrous Link {} pairing PIN", i + 1));
                            ui.label(RichText::new(if l.pin.is_empty() { "Open link (anyone on the network can watch)" } else { "Encrypted; receivers need this PIN" }).font(theme::font_ui(theme::TYPE_MICRO)).color(theme::muted()));
                        });
                        ui.end_row();
                        label_cell(ui, "Port");
                        ui.add(DragValue::new(&mut l.port).range(0..=65535)).on_hover_text("0 = automatic (47778 or next free)")
                            .accessible_name(format!("Ferrous Link {} port", i + 1));
                        ui.end_row();
                        label_cell(ui, "Receivers use");
                        ui.vertical(|ui| {
                            // The port actually bound, once this output is running.
                            let live = link_ports.iter().find(|(n, _)| *n == l.name).map(|(_, p)| *p);
                            match live {
                                Some(port) => {
                                    let addrs = ferrous_link::discovery::local_addresses();
                                    if addrs.is_empty() {
                                        ui.label(RichText::new("No network adapter is connected.").font(theme::font_ui(theme::TYPE_MICRO)).color(theme::warn()));
                                    }
                                    for (adapter, ip, virt) in addrs {
                                        ui.horizontal(|ui| {
                                            let text = format!("{ip}:{port}");
                                            let r = ui.add(egui::Label::new(RichText::new(&text).monospace().color(if virt { theme::muted() } else { theme::text() })).sense(egui::Sense::click()));
                                            if r.on_hover_text("Click to copy").clicked() {
                                                ui.ctx().copy_text(text);
                                            }
                                            ui.label(RichText::new(if virt { format!("{adapter} (virtual — usually not this one)") } else { adapter }).font(theme::font_ui(theme::TYPE_MICRO)).color(theme::muted()));
                                        });
                                    }
                                    ui.label(RichText::new("Or pick it by name in the receiver's Ferrous Link source.").font(theme::font_ui(theme::TYPE_MICRO)).color(theme::muted()));
                                }
                                None => {
                                    ui.label(RichText::new("Not running: enable it and click Apply.").font(theme::font_ui(theme::TYPE_MICRO)).color(theme::warn()));
                                }
                            }
                        });
                        ui.end_row();
                    });
                });
            });
            ui.add_space(theme::SPACE_S);
        }
        if let Some(i) = remove {
            self.draft.links.remove(i);
        }
        if button(
            ui,
            "+ Add Ferrous Link output",
            Btn::Secondary,
            true,
            theme::control_height(),
            None,
        ) {
            let n = self.draft.links.len() + 1;
            self.draft.links.push(ferrous_core::LinkOutputSettings {
                enabled: true,
                name: format!("Ferrous Link {n}"),
                ..Default::default()
            });
        }
    }
}
