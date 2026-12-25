use super::*;
use crate::icons::Icon;
use crate::kit;

impl SettingsWindow {
    pub(in crate::settings_ui) fn record_tab(&mut self, ui: &mut egui::Ui, probe: &ProbeState) {
        let focus = self.pending_field_path();
        let focus = focus.as_deref();
        title(ui, "Where recordings go");
        let r = &mut self.draft.record;
        card(ui, |ui| {
            row(ui, "record.folder", "Folder", "", focus, |ui| {
                if kit::button(ui, Some(Icon::Folder), "Browse").clicked() {
                    if let Some(dir) = rfd::FileDialog::new()
                        .set_directory(&r.folder)
                        .pick_folder()
                    {
                        r.folder = dir;
                    }
                }
                let mut folder = r.folder.display().to_string();
                if text(ui, "Recording folder", &mut folder, "", 320.0, false).changed() {
                    r.folder = folder.into();
                }
            });
            row(
                ui,
                "record.filename_format",
                "File name",
                "%Y is the year, %m the month, %d the day, %H-%M-%S the time",
                focus,
                |ui| {
                    text(
                        ui,
                        "File name format",
                        &mut r.filename_format,
                        "%Y-%m-%d %H-%M-%S",
                        260.0,
                        false,
                    );
                },
            );
            let risky = matches!(r.format, RecordingFormat::Mp4 | RecordingFormat::Mov);
            let (what, ink) = if risky {
                (
                    "Can't be opened if the app or PC crashes while recording. MKV is safer",
                    theme::warn(),
                )
            } else {
                ("Safe if your PC crashes", theme::muted())
            };
            row_with(
                ui,
                None,
                "record.format",
                "File type",
                what,
                ink,
                focus,
                |ui| {
                    pick(
                        ui,
                        "fmt",
                        "Recording format",
                        r.format.label(),
                        280.0,
                        |ui| {
                            for f in RecordingFormat::ALL {
                                ui.selectable_value(&mut r.format, f, f.label());
                            }
                        },
                    );
                },
            );
        });
        card(ui, |ui| self.recording_follows(ui));

        title(ui, "Quality");
        ui.horizontal(|ui| {
            crate::presets_ui::quick_row(ui, &mut self.presets, &mut self.draft, probe);
        });
        ui.add_space(6.0);
        let r = &mut self.draft.record;
        card(ui, |ui| {
            let what = "Records with the encoder and bitrate from the Stream page";
            flag(
                ui,
                "record.same_as_stream",
                "Same as the stream",
                what,
                focus,
                &mut r.same_as_stream,
            );
        });
        if !r.same_as_stream {
            encoder_editor(
                ui,
                "rec_enc",
                "record.encoder",
                &mut r.encoder,
                probe,
                focus,
            );
        }

        title(ui, "Sound");
        card(ui, |ui| {
            let what =
                "Records each one separately, for editing. The mixer decides what goes on which";
            row(
                ui,
                "record.audio_tracks",
                "Audio tracks",
                what,
                focus,
                |ui| {
                    tracks(ui, &mut r.audio_tracks);
                },
            );
            row(ui, "record.audio_codec", "Sound format", "", focus, |ui| {
                let opus_ok = matches!(probe, ProbeState::Done(p) if p.audio.opus);
                pick(
                    ui,
                    "acodec",
                    "Recording audio codec",
                    r.audio_codec.label(),
                    220.0,
                    |ui| {
                        for c in AudioCodec::ALL {
                            let ok = c != AudioCodec::Opus
                                || opus_ok
                                || !matches!(probe, ProbeState::Done(_));
                            ui.add_enabled_ui(ok, |ui| {
                                ui.selectable_value(&mut r.audio_codec, c, c.label())
                            });
                        }
                    },
                );
            });
            if matches!(r.audio_codec, AudioCodec::Aac | AudioCodec::Opus) {
                row(
                    ui,
                    "record.audio_bitrate_kbps",
                    "Sound quality",
                    "",
                    focus,
                    |ui| {
                        number(
                            ui,
                            "Recording audio bitrate",
                            &mut r.audio_bitrate_kbps,
                            64..=512,
                            "kbps",
                        );
                    },
                );
            }
        });

        title(ui, "Replay buffer");
        let tall = self.draft.video.vertical.is_some();
        let rp = &mut self.draft.replay;
        card(ui, |ui| {
            let what = "Press your hotkey after something great happens. Kept in memory until then";
            row(
                ui,
                "replay.seconds",
                "Always ready to save the last",
                what,
                focus,
                |ui| {
                    kit::slider_inline(
                        ui,
                        "Replay buffer length",
                        &mut rp.seconds,
                        5..=600,
                        5..=120,
                        kit::Unit::of(" s"),
                    );
                },
            );
            row(ui, "replay.format", "Clip file type", "", focus, |ui| {
                pick(
                    ui,
                    "rpfmt",
                    "Replay clip format",
                    rp.format.label(),
                    260.0,
                    |ui| {
                        for f in [
                            RecordingFormat::Mkv,
                            RecordingFormat::Mp4,
                            RecordingFormat::Mov,
                        ] {
                            ui.selectable_value(&mut rp.format, f, f.label());
                        }
                    },
                );
            });
            if tall {
                let what = "Ready to post to TikTok, Shorts or Reels";
                flag(
                    ui,
                    "replay.vertical_too",
                    "Also save a vertical clip",
                    what,
                    focus,
                    &mut rp.vertical_too,
                );
            }
        });
    }
}
