// Moved verbatim from settings_ui.rs (APP-SPLIT-PLAN-2, commit 2).
use super::*;

impl SettingsWindow {
    /// Recording, split into the three sections its sub-nav declares: the file, the encoder it
    /// shares with Stream, and the replay buffer. No control is lost or duplicated.
    pub(in crate::settings_ui) fn record_tab(&mut self, ui: &mut egui::Ui, probe: &ProbeState) {
        let focus = self.pending_field_path();
        self.recording_follows(ui);
        match self.sub {
            1 => {
                crate::presets_ui::quick_row(ui, &mut self.presets, &mut self.draft, probe);
                let r = &mut self.draft.record;
                let same = ui.checkbox(&mut r.same_as_stream, "Use the streaming encoder settings");
                focus_mark(ui, same, "record.same_as_stream", focus.as_deref());
                if !r.same_as_stream {
                    encoder_editor(
                        ui,
                        "rec_enc",
                        "record.encoder",
                        &mut r.encoder,
                        probe,
                        focus.as_deref(),
                    );
                }
                ui.add_space(theme::SPACE_XS);
                ui.label(
                    RichText::new(
                        "The encoder Recording shares with Stream. Service, server and key are on the Stream page.",
                    )
                    .font(theme::font_ui(theme::TYPE_MICRO))
                    .color(theme::muted()),
                );
            }
            2 => {
                let has_vertical = self.draft.video.vertical.is_some();
                let rp = &mut self.draft.replay;
                if has_vertical {
                    let response = ui.checkbox(
                        &mut rp.vertical_too,
                        "Also save a vertical (9:16) clip, ready to post",
                    );
                    focus_mark(ui, response, "replay.vertical_too", focus.as_deref());
                    ui.add_space(theme::SPACE_XS);
                }
                egui::Grid::new("rec_replay")
                    .num_columns(2)
                    .spacing([theme::SPACE_L, theme::SPACE_S])
                    .show(ui, |ui| {
                        focus_row_label(ui, "replay.seconds", "Keep the last", focus.as_deref());
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = theme::SPACE_S;
                            ui.add(
                                DragValue::new(&mut rp.seconds)
                                    .range(5..=600)
                                    .suffix(" s"),
                            )
                            .accessible_name("Replay buffer length");
                            let combo = ComboBox::from_id_salt("rpfmt")
                                .selected_text(rp.format.label())
                                .show_ui(ui, |ui| {
                                    for f in [
                                        RecordingFormat::Mkv,
                                        RecordingFormat::Mp4,
                                        RecordingFormat::Mov,
                                    ] {
                                        ui.selectable_value(&mut rp.format, f, f.label());
                                    }
                                });
                            let combo_response =
                                combo.response.accessible_name("Replay clip format");
                            focus_mark(ui, combo_response, "replay.format", focus.as_deref());
                        });
                        ui.end_row();
                        hint_row(
                            ui,
                            "The buffer keeps this much video in memory, ready to save with the replay hotkey.",
                        );
                    });
            }
            _ => {
                let r = &mut self.draft.record;
                egui::Grid::new("rec")
                    .num_columns(2)
                    .spacing([theme::SPACE_L, theme::SPACE_S])
                    .show(ui, |ui| {
                        focus_row_label(ui, "record.folder", "Folder", focus.as_deref());
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = theme::SPACE_S;
                            let mut folder = r.folder.display().to_string();
                            if ui
                                .add(egui::TextEdit::singleline(&mut folder).desired_width(330.0))
                                .accessible_name("Recording folder")
                                .changed()
                            {
                                r.folder = folder.into();
                            }
                            if button(
                                ui,
                                "Browse…",
                                Btn::Secondary,
                                true,
                                theme::control_height_compact(),
                                None,
                            ) {
                                if let Some(dir) = rfd::FileDialog::new()
                                    .set_directory(&r.folder)
                                    .pick_folder()
                                {
                                    r.folder = dir;
                                }
                            }
                        });
                        ui.end_row();
                        focus_row_label(
                            ui,
                            "record.filename_format",
                            "File name",
                            focus.as_deref(),
                        );
                        ui.add(
                            egui::TextEdit::singleline(&mut r.filename_format).desired_width(220.0),
                        )
                        .on_hover_text("strftime format, e.g. %Y-%m-%d %H-%M-%S")
                        .accessible_name("File name format");
                        ui.end_row();
                        focus_row_label(ui, "record.format", "Format", focus.as_deref());
                        ComboBox::from_id_salt("fmt")
                            .selected_text(r.format.label())
                            .show_ui(ui, |ui| {
                                for f in RecordingFormat::ALL {
                                    ui.selectable_value(&mut r.format, f, f.label());
                                }
                            })
                            .response
                            .accessible_name("Recording format");
                        ui.end_row();
                        focus_text(ui, "record.audio_codec", "Audio codec", focus.as_deref());
                        let opus_ok = matches!(probe, ProbeState::Done(p) if p.audio.opus);
                        ComboBox::from_id_salt("acodec")
                            .selected_text(r.audio_codec.label())
                            .show_ui(ui, |ui| {
                                for c in AudioCodec::ALL {
                                    let enabled = c != AudioCodec::Opus
                                        || opus_ok
                                        || !matches!(probe, ProbeState::Done(_));
                                    ui.add_enabled_ui(enabled, |ui| {
                                        ui.selectable_value(&mut r.audio_codec, c, c.label());
                                    });
                                }
                            })
                            .response
                            .accessible_name("Recording audio codec");
                        ui.end_row();
                        if matches!(r.audio_codec, AudioCodec::Aac | AudioCodec::Opus) {
                            focus_row_label(
                                ui,
                                "record.audio_bitrate_kbps",
                                "Audio bitrate",
                                focus.as_deref(),
                            );
                            ui.add(
                                DragValue::new(&mut r.audio_bitrate_kbps)
                                    .range(64..=512)
                                    .suffix(" kbps"),
                            )
                            .accessible_name("Recording audio bitrate");
                            ui.end_row();
                        }
                        focus_row_label(
                            ui,
                            "record.audio_tracks",
                            "Audio tracks",
                            focus.as_deref(),
                        );
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = theme::SPACE_S;
                            for t in 0..6 {
                                let mut on = r.audio_tracks & (1 << t) != 0;
                                let response = ui
                                    .checkbox(&mut on, format!("{}", t + 1))
                                    .accessible_name(format!("Audio track {}", t + 1));
                                if response.changed() {
                                    r.audio_tracks ^= 1 << t;
                                    if r.audio_tracks == 0 {
                                        r.audio_tracks = 1;
                                    }
                                }
                            }
                        });
                        ui.end_row();
                    });
                if matches!(r.format, RecordingFormat::Mp4 | RecordingFormat::Mov) {
                    ui.add_space(theme::SPACE_XS);
                    ui.label(
                        RichText::new("⚠ MP4/MOV files are unreadable if the app crashes mid-recording. MKV or fragmented MP4 are safer.")
                            .font(theme::font_ui(theme::TYPE_MICRO))
                            .color(theme::warn()),
                    );
                }
            }
        }
    }
}
