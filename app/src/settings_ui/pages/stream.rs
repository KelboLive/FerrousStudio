// Moved verbatim from settings_ui.rs (APP-SPLIT-PLAN-2, commit 2).
use super::*;

impl SettingsWindow {
    /// The Stream tab's preset chooser. Choosing a preset writes only its declared fields into the
    /// draft, so the pending-changes panel shows exactly what it would change; Preview changes
    /// applies it again after a revert. Nothing is saved or applied here.
    ///
    /// The chooser, the one-line reason and the hardware warning share the field grid's control
    /// column, and both text lines are reserved whether or not they hold text, so choosing a preset
    /// or probing the hardware cannot reflow the tab.
    pub(in crate::settings_ui) fn preset_row(&mut self, ui: &mut egui::Ui, probe: &ProbeState) {
        let hardware = match probe {
            ProbeState::Done(p) => Some(p.working.iter().any(|info| info.vendor.is_hardware())),
            _ => None,
        };
        theme::card().show(ui, |ui| {
            egui::Grid::new("settings_presets")
                .num_columns(2)
                .spacing([theme::SPACE_L, theme::SPACE_XS])
                .show(ui, |ui| {
                    ui.allocate_ui_with_layout(
                        egui::vec2(LABEL_W, theme::control_height()),
                        egui::Layout::left_to_right(egui::Align::Center),
                        |ui| {
                            ui.label(
                                RichText::new("Presets")
                                    .font(theme::font_display(theme::TYPE_BODY))
                                    .color(theme::text()),
                            );
                        },
                    );
                    ui.vertical(|ui| {
                        ui.spacing_mut().item_spacing.y = theme::SPACE_XS;
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = theme::SPACE_S;
                            let current = self
                                .preset_id
                                .and_then(presets::find)
                                .map(|preset| preset.name)
                                .unwrap_or("Choose a preset");
                            let mut chosen: Option<&'static str> = None;
                            egui::ComboBox::from_id_salt("settings_preset")
                                .selected_text(current)
                                .width(250.0)
                                .show_ui(ui, |ui| {
                                    for preset in presets::all() {
                                        if ui
                                            .selectable_label(
                                                self.preset_id == Some(preset.id),
                                                preset.name,
                                            )
                                            .on_hover_text(preset.source)
                                            .clicked()
                                        {
                                            chosen = Some(preset.id);
                                        }
                                    }
                                })
                                .response
                                .accessible_name("Preset");
                            if button(
                                ui,
                                "Preview changes",
                                Btn::Ghost,
                                self.preset_id.is_some(),
                                theme::control_height_compact(),
                                Some(
                                    "Writes the preset's fields into the draft. Nothing is applied \
                                     or saved until you press Apply.",
                                ),
                            ) {
                                chosen = self.preset_id;
                            }
                            if let Some(id) = chosen {
                                self.preset_id = Some(id);
                                if let Some(preset) = presets::find(id) {
                                    self.draft = preset.applied(&self.draft);
                                    ui.ctx().request_repaint();
                                }
                            }
                        });
                        let width = ui.available_width().clamp(120.0, 560.0);
                        // The one-line reason: reserved even with no preset chosen.
                        let reason = self.preset_id.and_then(presets::find);
                        let response = ui
                            .allocate_ui_with_layout(
                                egui::vec2(width, LINE_H),
                                egui::Layout::left_to_right(egui::Align::Center),
                                |ui| {
                                    ui.add(
                                        egui::Label::new(
                                            RichText::new(reason.map(|p| p.summary).unwrap_or(""))
                                                .font(theme::font_ui(theme::TYPE_MICRO))
                                                .color(theme::muted()),
                                        )
                                        .truncate(),
                                    )
                                },
                            )
                            .inner;
                        if let Some(preset) = reason {
                            response.on_hover_text(format!(
                                "{} · {} fields · {}",
                                preset.platform.label(),
                                preset.fields.len(),
                                preset.source
                            ));
                        }
                        // The hardware warning: always two lines high, so the tab does not move
                        // when the rule starts (or stops) applying.
                        let warning =
                            reason.and_then(|preset| preset.warning(&self.draft, hardware));
                        match warning {
                            Some(warning) => {
                                ui.allocate_ui_with_layout(
                                    egui::vec2(width, LINE_H * 2.0),
                                    egui::Layout::left_to_right(egui::Align::Min),
                                    |ui| {
                                        ui.add(egui::Label::new(
                                            RichText::new(warning)
                                                .font(theme::font_ui(theme::TYPE_MICRO))
                                                .color(theme::warn()),
                                        ));
                                    },
                                );
                            }
                            None => {
                                ui.allocate_exact_size(
                                    egui::vec2(width, LINE_H * 2.0),
                                    egui::Sense::hover(),
                                );
                            }
                        }
                    });
                    ui.end_row();
                });
        });
    }

    /// The one switch for what the primary output is made for, with its consequence on the next
    /// line: the canvas sizes and the number of encoder sessions a start opens. `Vertical` without
    /// a vertical canvas offers the fix here instead of failing at Go Live.
    ///
    /// Stream's per-destination canvas and Recording's read-only summary both read this value, so
    /// there is exactly one place that can disagree — and it is this row.
    pub(in crate::settings_ui) fn output_mode_control(
        &mut self,
        ui: &mut egui::Ui,
        focus: Option<&str>,
    ) {
        let mut fix_vertical = false;
        egui::Grid::new("stream_output")
            .num_columns(2)
            .spacing([theme::SPACE_L, theme::SPACE_S])
            .show(ui, |ui| {
                focus_row_label(ui, "output", "Mode", focus);
                ui.vertical(|ui| {
                    let selected = OutputMode::ALL
                        .iter()
                        .position(|mode| *mode == self.draft.output)
                        .unwrap_or(0);
                    let sessions = format!(", {}", output_sessions_text(&self.draft));
                    if let Some(index) = segmented(
                        ui,
                        "output_mode",
                        "Output mode",
                        Some(&sessions),
                        &["Landscape", "Vertical", "Both"],
                        selected,
                        &[true; 3],
                        &[None; 3],
                        theme::font_ui(theme::TYPE_BODY),
                        theme::control_height(),
                    ) {
                        self.draft.output = OutputMode::ALL[index];
                        ui.ctx().request_repaint();
                    }
                    ui.add_space(theme::SPACE_XS);
                    // The consequence: exactly what this mode outputs and what it costs in
                    // sessions. Equal to the diff row's value, so the pending panel repeats it
                    // rather than saying something different.
                    let needs_vertical = output_needs_vertical(&self.draft);
                    ui.label(
                        RichText::new(output_consequence(&self.draft))
                            .font(theme::font_mono(theme::TYPE_BODY))
                            .color(if needs_vertical {
                                theme::warn()
                            } else {
                                theme::text()
                            }),
                    );
                    ui.add_space(theme::SPACE_XS);
                    // One sentence of plain language for the selected mode; it wraps instead of
                    // clipping when the interface scale narrows the control column.
                    ui.add(
                        egui::Label::new(
                            RichText::new(output_sentence(self.draft.output))
                                .font(theme::font_ui(theme::TYPE_MICRO))
                                .color(theme::muted()),
                        )
                        .wrap(),
                    );
                    if needs_vertical {
                        ui.add_space(theme::SPACE_XS);
                        // Wraps instead of clipping when the interface scale makes the control
                        // column narrower than the sentence plus the fix.
                        ui.horizontal_wrapped(|ui| {
                            ui.spacing_mut().item_spacing.x = theme::SPACE_S;
                            ui.label(
                                RichText::new(if self.draft.output == OutputMode::Both {
                                    "Both needs the vertical canvas for its second canvas."
                                } else {
                                    "Vertical output needs the vertical canvas."
                                })
                                .font(theme::font_ui(theme::TYPE_MICRO))
                                .color(theme::warn()),
                            );
                            fix_vertical = link_button(
                                ui,
                                "Turn on the vertical canvas",
                                Some(
                                    "Turns it on at 1080 × 1920 and opens Video → Canvas, where the \
                                     size is set.",
                                ),
                            );
                        });
                    }
                });
                ui.end_row();
            });
        if fix_vertical {
            // The fix is applied to the draft (one pending row) and the exact control it moved is
            // opened and ringed, so the size is one glance away.
            self.draft.video.vertical = Some((1080, 1920));
            self.tab = Tab::Video;
            self.sub = 0;
            self.search.clear();
            self.pending_field = Some(("video.vertical".to_string(), Instant::now()));
            ui.ctx().request_repaint();
        }
    }

    pub(in crate::settings_ui) fn stream_tab(&mut self, ui: &mut egui::Ui, probe: &ProbeState) {
        let focus = self.pending_field_path();
        // First on the page: what this output is made for, with its consequence. It is the one
        // choice the rest of the page and Recording follow.
        section(ui, "Output");
        self.output_mode_control(ui, focus.as_deref());
        self.preset_row(ui, probe);
        section(ui, "Stream service");
        let s = &mut self.draft.stream;
        egui::Grid::new("stream")
            .num_columns(2)
            .spacing([theme::SPACE_L, theme::SPACE_S])
            .show(ui, |ui| {
                focus_row_label(ui, "stream.service", "Service", focus.as_deref());
                ComboBox::from_id_salt("service")
                    .selected_text(&s.service)
                    .show_ui(ui, |ui| {
                        for (name, url) in STREAM_SERVICES {
                            if ui.selectable_label(s.service == *name, *name).clicked() {
                                s.service = name.to_string();
                                if !url.is_empty() {
                                    s.server = url.to_string();
                                }
                            }
                        }
                    })
                    .response
                    .accessible_name("Stream service");
                ui.end_row();
                focus_row_label(ui, "stream.server", "Server", focus.as_deref());
                full_width_text(ui, &mut s.server).accessible_name("Stream server");
                ui.end_row();
                focus_row_label(ui, "stream.key", "Stream key", focus.as_deref());
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = theme::SPACE_S;
                    ui.add(
                        egui::TextEdit::singleline(&mut s.key)
                            .password(!self.show_key)
                            .desired_width(330.0),
                    )
                    .accessible_name("Stream key");
                    ui.toggle_value(&mut self.show_key, "Show")
                        .accessible_name("Show stream key");
                });
                ui.end_row();
                focus_row_label(
                    ui,
                    "stream.audio_bitrate_kbps",
                    "Audio bitrate",
                    focus.as_deref(),
                );
                ui.add(
                    DragValue::new(&mut s.audio_bitrate_kbps)
                        .range(64..=320)
                        .suffix(" kbps"),
                )
                .accessible_name("Stream audio bitrate");
                ui.end_row();
                focus_row_label(ui, "stream.audio_track", "Audio track", focus.as_deref());
                ComboBox::from_id_salt("strack")
                    .selected_text(format!("Track {}", s.audio_track + 1))
                    .show_ui(ui, |ui| {
                        for t in 0..6 {
                            ui.selectable_value(&mut s.audio_track, t, format!("Track {}", t + 1));
                        }
                    })
                    .response
                    .accessible_name("Stream audio track");
                ui.end_row();
                hint_row(
                    ui,
                    "RTMP/RTMPS, SRT (srt://…) and WHIP (https://…) are supported.",
                );
            });
        section(ui, "Video encoder");
        encoder_editor(
            ui,
            "stream_enc",
            "stream.encoder",
            &mut s.encoder,
            probe,
            focus.as_deref(),
        );

        section(ui, "Output");
        self.output_mode_control(ui, focus.as_deref());

        section(ui, "Additional destinations (multistream)");
        ui.label(RichText::new("Each destination starts with Start Streaming and has its own canvas, encoder and bitrate. Leave the main server empty to stream only to these.").font(theme::font_ui(theme::TYPE_MICRO)).color(theme::muted()));
        let output_mode = self.draft.output;
        let has_vertical = self.draft.video.vertical.is_some();
        // The canvas selector is shown only where the choice can actually differ: `Vertical` derives
        // every destination's canvas from the mode, and without a vertical canvas there is only one
        // canvas to stream. Either way a second control would be a value the user cannot change
        // (or one that silently disagrees with Output above).
        let canvas_selectable = output_mode != OutputMode::Vertical && has_vertical;
        if !canvas_selectable {
            ui.label(
                RichText::new(if output_mode == OutputMode::Vertical {
                    "Every destination streams the vertical canvas; the per-destination canvas is \
                     set by Output above."
                } else {
                    "Every destination streams the landscape canvas. Turn on the vertical canvas in \
                     Video → Canvas to give a destination the 9:16 one."
                })
                .font(theme::font_ui(theme::TYPE_MICRO))
                .color(theme::muted()),
            );
        }
        let mut remove = None;
        for (i, d) in self.draft.destinations.iter_mut().enumerate() {
            ui.push_id(("dest", i), |ui| {
                theme::card().show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = theme::SPACE_S;
                        ui.checkbox(&mut d.enabled, "")
                            .accessible_name(format!("Destination {} enabled", i + 1));
                        ui.add(egui::TextEdit::singleline(&mut d.name).desired_width(160.0))
                            .accessible_name(format!("Destination {} name", i + 1));
                        if canvas_selectable {
                            ComboBox::from_id_salt("canvas").selected_text(match d.canvas { Canvas::Main => "Main canvas", Canvas::Vertical => "Vertical canvas" }).show_ui(ui, |ui| {
                                ui.selectable_value(&mut d.canvas, Canvas::Main, "Main canvas");
                                ui.selectable_value(&mut d.canvas, Canvas::Vertical, "Vertical canvas");
                            }).response.accessible_name(format!("Destination {} canvas", i + 1));
                        }
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if icon_button(ui, "✖", &format!("Remove destination {}", i + 1), true) {
                                remove = Some(i);
                            }
                        });
                    });
                    if d.canvas == Canvas::Vertical && !has_vertical {
                        ui.colored_label(theme::warn(), "Turn on the vertical canvas in Settings > Video.");
                    }
                    ui.checkbox(&mut d.ask_each_time, "Ask for server and key each time I go live (TikTok issues new ones per session)")
                        .accessible_name(format!("Destination {} ask for server and key each time", i + 1));
                    if !d.ask_each_time {
                        ui.add(egui::TextEdit::singleline(&mut d.server).hint_text("Server URL").desired_width(f32::INFINITY))
                            .accessible_name(format!("Destination {} server", i + 1));
                        ui.add(egui::TextEdit::singleline(&mut d.key).hint_text("Stream key").password(true).desired_width(f32::INFINITY))
                            .accessible_name(format!("Destination {} stream key", i + 1));
                    }
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = theme::SPACE_S;
                        crate::widgets::row_label(ui, "Output");
                        ui.add(DragValue::new(&mut d.output_width).range(0..=7680))
                            .accessible_name(format!("Destination {} output width", i + 1));
                        ui.label("×");
                        ui.add(DragValue::new(&mut d.output_height).range(0..=7680))
                            .accessible_name(format!("Destination {} output height", i + 1));
                        ui.label(RichText::new("0 = canvas size").font(theme::font_ui(theme::TYPE_MICRO)).color(theme::muted()));
                        label_cell(ui, "Audio");
                        ui.add(DragValue::new(&mut d.audio_bitrate_kbps).range(64..=320).suffix(" kbps"))
                            .accessible_name(format!("Destination {} audio bitrate", i + 1));
                    });
                    egui::CollapsingHeader::new("Encoder").id_salt("enc").show(ui, |ui| {
                        encoder_editor(
                            ui,
                            &format!("dest_enc{i}"),
                            &format!("destinations.{i}.encoder"),
                            &mut d.encoder,
                            probe,
                            focus.as_deref(),
                        );
                    });
                });
            });
        }
        if let Some(i) = remove {
            self.draft.destinations.remove(i);
        }
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = theme::SPACE_S;
            if button(
                ui,
                "+ Add destination",
                Btn::Secondary,
                true,
                theme::control_height(),
                None,
            ) {
                self.draft
                    .destinations
                    .push(ferrous_core::StreamDestination {
                        name: format!("Destination {}", self.draft.destinations.len() + 1),
                        ..Default::default()
                    });
            }
            if button(
                ui,
                "+ TikTok LIVE (vertical)",
                Btn::Secondary,
                true,
                theme::control_height(),
                None,
            ) {
                let enc = match probe {
                    ProbeState::Done(p) => ferrous_encode::autoconfig::pick_encoder(
                        &p.working,
                        ferrous_encode::autoconfig::Goal::Streaming,
                    )
                    .map(|e| e.name)
                    .unwrap_or("libx264"),
                    _ => "libx264",
                };
                self.draft
                    .destinations
                    .push(ferrous_core::StreamDestination::tiktok(enc));
                if self.draft.video.vertical.is_none() {
                    self.draft.video.vertical = Some((1080, 1920));
                }
            }
        });
    }

    /// Recording has no canvas control of its own: Output mode on Stream decides it, and this row
    /// says what that means instead of offering a second value that could disagree. The action
    /// opens the one control.
    pub(in crate::settings_ui) fn recording_follows(&mut self, ui: &mut egui::Ui) {
        let mode = self.draft.output;
        let mut open_stream = false;
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = theme::SPACE_S;
            label_cell(ui, "Recording follows");
            ui.label(
                RichText::new(output_mode_name(mode))
                    .font(theme::font_ui(theme::TYPE_BODY))
                    .color(theme::text()),
            );
        });
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 0.0;
            ui.add_space(CONTROL_X);
            open_stream = link_button(
                ui,
                "Change in Stream",
                Some("Opens Stream → Output, the one place this is set."),
            );
        });
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 0.0;
            ui.add_space(CONTROL_X);
            ui.add(
                egui::Label::new(
                    RichText::new(match mode {
                        OutputMode::Landscape => {
                            "One 16:9 file, from the same canvas the stream uses."
                        }
                        OutputMode::Vertical => {
                            "One 9:16 file; the horizontal canvas is not recorded."
                        }
                        OutputMode::Both => {
                            "Two files: the 16:9 recording and its 9:16 companion, in two encoder \
                             sessions."
                        }
                    })
                    .font(theme::font_ui(theme::TYPE_MICRO))
                    .color(theme::muted()),
                )
                .wrap(),
            );
        });
        if open_stream {
            self.tab = Tab::Stream;
            self.sub = 0;
            self.search.clear();
            ui.ctx().request_repaint();
        }
    }
}
