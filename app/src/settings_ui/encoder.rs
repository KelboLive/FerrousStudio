// Moved verbatim from settings_ui.rs (APP-SPLIT-PLAN-2, commit 1).
use super::*;

/// Encoder picker plus the knobs that apply to the chosen encoder. `path_prefix` is the settings
/// path of the encoder object (`stream.encoder`, `record.encoder`, `destinations.N.encoder`) so a
/// search result can ring the exact row.
/// The preset to use after the encoder changed, given the preset the profile had: kept when the new
/// encoder lists it (or it is empty, which means "the encoder's default"), otherwise the encoder's
/// catalog default. A preset is a name one encoder family knows — `p5` is not one x264 knows, and
/// `veryfast` is not one NVENC does — so leaving it behind is what made FFmpeg reject
/// `-c:v h264_nvenc -preset veryfast` at start.
pub fn preset_after_switch(encoder: &str, current: &str) -> String {
    match catalog::find(encoder) {
        Some(info) if current.trim().is_empty() || info.presets.contains(&current) => {
            current.to_string()
        }
        Some(info) => info.default_preset.to_string(),
        // An encoder this build does not know: no opinion, leave the preset alone.
        None => current.to_string(),
    }
}

/// The hover a pending-changes row gets when it is a preset: why changing the encoder changes it.
pub fn preset_row_hover(key_path: &str) -> Option<&'static str> {
    key_path.ends_with(".encoder.preset").then_some(
        "Presets belong to an encoder family: x264's `veryfast` is not a name NVENC \
                    knows, and `p5` is not one x264 does. The preset follows the encoder you pick.",
    )
}

pub fn encoder_editor(
    ui: &mut egui::Ui,
    id: &str,
    path_prefix: &str,
    e: &mut EncoderSettings,
    probe: &ProbeState,
    focus: Option<&str>,
) {
    // The preset follows the encoder: a preset is a name its own encoder family knows (`p5` is not
    // one x264 knows, `veryfast` is not one NVENC does). Capture both here and rewrite after the
    // grid, so any way of changing the encoder gets the rule.
    let encoder_before = e.encoder.clone();
    let preset_before = e.preset.clone();
    let available: Vec<&'static catalog::EncoderInfo> = match probe {
        ProbeState::Done(p) => p.working.clone(),
        _ => catalog::ENCODERS.iter().collect(),
    };
    let current_label = catalog::find(&e.encoder)
        .map(|i| i.display_name())
        .unwrap_or_else(|| e.encoder.clone());
    let scope = if path_prefix.starts_with("stream") {
        "Stream"
    } else if path_prefix.starts_with("record") {
        "Recording"
    } else {
        "Destination"
    };

    egui::Grid::new(id).num_columns(2).spacing([theme::SPACE_L, theme::SPACE_S]).show(ui, |ui| {
        focus_row_label(
            ui,
            &format!("{path_prefix}.encoder"),
            "Encoder",
            focus,
        );
        ComboBox::from_id_salt((id, "enc")).selected_text(current_label).width(340.0).show_ui(ui, |ui| {
            let mut last_vendor = None;
            for info in &available {
                if last_vendor != Some(info.vendor) {
                    ui.label(RichText::new(info.vendor.label()).font(theme::font_ui(theme::TYPE_MICRO)).color(theme::muted()));
                    last_vendor = Some(info.vendor);
                }
                let label = format!("  {} ({})", info.codec.label(), info.name);
                if ui.selectable_label(e.encoder == info.name, label).clicked() && e.encoder != info.name {
                    e.encoder = info.name.to_string();
                }
            }
        }).response.accessible_name(format!("{scope} encoder"));
        ui.end_row();

        if let ProbeState::Done(_) = probe {
            if !available.iter().any(|i| i.name == e.encoder) {
                warning_row(
                    ui,
                    "This encoder didn't pass the hardware test on this PC.",
                );
            }
        }

        if let Some(info) = catalog::find(&e.encoder) {
            focus_row_label(
                ui,
                &format!("{path_prefix}.preset"),
                "Quality profile",
                focus,
            );
            ui.horizontal(|ui| {
                let quality_mode = matches!(e.rate_control, RateControl::Quality | RateControl::Cqp);
                for level in ferrous_encode::presets::Level::ALL {
                    if level == ferrous_encode::presets::Level::Small && !quality_mode {
                        continue;
                    }
                    let want = ferrous_encode::presets::encoder_settings(info, level);
                    let on = e.preset == want.preset && e.b_frames == want.b_frames && (!quality_mode || e.quality == want.quality);
                    if ui
                        .selectable_label(on, level.label())
                        .accessible_name(format!("Quality profile: {}", level.label()))
                        .on_hover_text(level.blurb())
                        .clicked()
                    {
                        e.preset = want.preset;
                        e.b_frames = want.b_frames;
                        if quality_mode {
                            e.quality = want.quality;
                        }
                    }
                }
            });
            ui.end_row();
        }

        focus_row_label(
            ui,
            &format!("{path_prefix}.rate_control"),
            "Rate control",
            focus,
        );
        ComboBox::from_id_salt((id, "rc")).selected_text(e.rate_control.label()).show_ui(ui, |ui| {
            for rc in RateControl::ALL {
                ui.selectable_value(&mut e.rate_control, rc, rc.label());
            }
        }).response.accessible_name(format!("{scope} rate control"));
        ui.end_row();

        match e.rate_control {
            RateControl::Cbr | RateControl::Vbr => {
                focus_row_label(
                    ui,
                    &format!("{path_prefix}.bitrate_kbps"),
                    "Bitrate",
                    focus,
                );
                ui.add(DragValue::new(&mut e.bitrate_kbps).range(500..=150_000).speed(50).suffix(" kbps"))
                    .accessible_name(format!("{scope} bitrate"));
            }
            RateControl::Quality | RateControl::Cqp => {
                focus_text(
                    ui,
                    &format!("{path_prefix}.quality"),
                    if e.rate_control == RateControl::Quality { "Quality (CRF/CQ)" } else { "QP" },
                    focus,
                );
                ui.add(DragValue::new(&mut e.quality).range(0..=63))
                    .on_hover_text("Lower is better quality and bigger files. ~18–23 is typical for H.264.")
                    .accessible_name(format!("{scope} quality"));
            }
        }
        ui.end_row();
        let hint = match e.rate_control {
            RateControl::Cbr | RateControl::Vbr => format!(
                "≈ {:.1} GB per hour of video. Streaming it needs about {:.0} Mbps of upload speed.",
                crate::preflight::per_hour_gb(e.bitrate_kbps, 0),
                (e.bitrate_kbps as f32 * 1.3 / 1000.0).ceil()
            ),
            RateControl::Quality | RateControl::Cqp => "File size follows the picture: busy games make bigger files than a still desktop.".to_string(),
        };
        hint_row(ui, &hint);

    });
    // A preset belongs to the encoder family the user just chose: keep it when the new encoder
    // lists the name (or it is empty, "the encoder's default"), otherwise take the catalog default
    // (`ferrous_encode::catalog` is the one source of that). The pending-changes panel then shows
    // the encoder row and the preset row it changed.
    if e.encoder != encoder_before {
        e.preset = preset_after_switch(&e.encoder, &preset_before);
    }
    egui::CollapsingHeader::new(
        RichText::new("Advanced options")
            .font(theme::font_ui(theme::TYPE_MICRO))
            .color(theme::muted()),
    )
    .id_salt((id, "adv"))
    .default_open(!e.custom_args.is_empty())
    .show(ui, |ui| {
        egui::Grid::new((id, "advgrid"))
            .num_columns(2)
            .spacing([theme::SPACE_L, theme::SPACE_S])
            .show(ui, |ui| {
                if let Some(info) = catalog::find(&e.encoder) {
                    if !info.presets.is_empty() {
                        focus_row_label(ui, &format!("{path_prefix}.preset"), "Preset", focus);
                        let shown = if e.preset.is_empty() {
                            info.default_preset
                        } else {
                            e.preset.as_str()
                        };
                        ComboBox::from_id_salt((id, "preset"))
                            .selected_text(shown.to_string())
                            .show_ui(ui, |ui| {
                                for p in info.presets {
                                    ui.selectable_value(&mut e.preset, p.to_string(), *p);
                                }
                            })
                            .response
                            .accessible_name(format!("{scope} preset"));
                        ui.end_row();
                    }
                }

                focus_row_label(
                    ui,
                    &format!("{path_prefix}.keyframe_interval_secs"),
                    "Keyframe interval",
                    focus,
                );
                ui.add(
                    DragValue::new(&mut e.keyframe_interval_secs)
                        .range(1..=10)
                        .suffix(" s"),
                )
                .accessible_name(format!("{scope} keyframe interval"));
                ui.end_row();
                focus_row_label(ui, &format!("{path_prefix}.b_frames"), "B-frames", focus);
                ui.add(DragValue::new(&mut e.b_frames).range(0..=4))
                    .accessible_name(format!("{scope} B-frames"));
                ui.end_row();
                focus_row_label(
                    ui,
                    &format!("{path_prefix}.custom_args"),
                    "Custom FFmpeg options",
                    focus,
                );
                ui.add(
                    egui::TextEdit::singleline(&mut e.custom_args)
                        .hint_text("-tune zerolatency")
                        .desired_width(ui.available_width().min(720.0)),
                )
                .accessible_name(format!("{scope} custom FFmpeg options"));
                ui.end_row();
            });
    });
}
