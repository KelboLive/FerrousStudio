//! The Record settings tab: recording folder, format, and encoder.

use super::*;
use crate::icons::Icon;
use crate::kit;

impl SettingsWindow {
    pub(in crate::settings_ui) fn record_tab(&mut self, ui: &mut egui::Ui, probe: &ProbeState) {
        let focus = self.pending_field_path();
        let focus = focus.as_deref();
        let encoder = self.draft.effective_record_encoder().encoder.clone();
        // What this recording will really be: see `Settings::recording_container`.
        let fits = self.draft.recording_container();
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
            let (used, _) = fits;
            let (what, ink) = if used == r.format {
                ("Safe if your PC crashes".to_string(), theme::muted())
            } else {
                let what = format!(
                    "{} files can't hold AV1 video, so this records as {}",
                    short(r.format),
                    short(used)
                );
                (what, theme::warn())
            };
            row_with(
                ui,
                None,
                "record.format",
                "File type",
                &what,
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
                                ui.add_enabled_ui(f.holds_video(&encoder), |ui| {
                                    let pick = ui.selectable_value(&mut r.format, f, f.label());
                                    if pick.clicked() {
                                        r.audio_codec = f.audio_for(r.audio_codec);
                                    }
                                    pick.on_disabled_hover_text("Can't hold AV1 video");
                                });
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
        ui.add_space(theme::row_gap());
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
            let (used, _) = fits;
            let sound = used.audio_for(r.audio_codec);
            let (what, ink) = if sound == r.audio_codec {
                (String::new(), theme::muted())
            } else {
                let what = format!(
                    "{} files can't hold {}, so this records as {}",
                    short(used),
                    plain(r.audio_codec),
                    plain(sound)
                );
                (what, theme::warn())
            };
            let path = "record.audio_codec";
            row_with(ui, None, path, "Sound format", &what, ink, focus, |ui| {
                let opus_ok = matches!(probe, ProbeState::Done(p) if p.audio.opus);
                pick(
                    ui,
                    "acodec",
                    "Recording audio codec",
                    r.audio_codec.label(),
                    220.0,
                    |ui| {
                        for c in AudioCodec::ALL {
                            let here = c != AudioCodec::Opus
                                || opus_ok
                                || !matches!(probe, ProbeState::Done(_));
                            let why = if here {
                                format!("{} files can't hold this", short(used))
                            } else {
                                "Your FFmpeg can't make this".to_string()
                            };
                            ui.add_enabled_ui(here && used.holds_audio(c), |ui| {
                                ui.selectable_value(&mut r.audio_codec, c, c.label())
                                    .on_disabled_hover_text(why);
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
            let what = "Goes on by itself when you go live, and off when the stream ends";
            flag(
                ui,
                "replay.with_stream",
                "Start with your stream",
                what,
                focus,
                &mut rp.with_stream,
            );
            if rp.with_stream {
                flag(
                    ui,
                    "replay.keep_after_stream",
                    "Keep it on after the stream ends",
                    "",
                    focus,
                    &mut rp.keep_after_stream,
                );
            }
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
            let av1 = ferrous_core::settings::is_av1(&encoder);
            let what = if av1 {
                "Clips use HEVC or H.264 instead of AV1, which the replay buffer can't hold"
            } else {
                ""
            };
            row(ui, "replay.format", "Clip file type", what, focus, |ui| {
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

/// A file type as people call it.
fn short(format: RecordingFormat) -> &'static str {
    match format {
        RecordingFormat::Mkv => "MKV",
        RecordingFormat::Mp4 | RecordingFormat::FragmentedMp4 => "MP4",
        RecordingFormat::Mov => "MOV",
        RecordingFormat::MpegTs => "MPEG-TS",
        RecordingFormat::Flv => "FLV",
    }
}

/// A sound format without the note its label carries.
fn plain(codec: AudioCodec) -> &'static str {
    codec.label().split(' ').next().unwrap_or_default()
}
