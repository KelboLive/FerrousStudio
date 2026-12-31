//! Settings UI encoder: encoder configuration and presets.
//!
//! This file implements encoder configuration: encoder selection, preset
//! management, and encoder settings. Agents working on encoder settings
//! should read this first.

use super::*;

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

/// The encoder and what it is set to, as one card. `path_prefix` is where it is in the profile
/// (`stream.encoder`, `record.encoder`, `destinations.N.encoder`), so a search can find the row.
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

    let at = |field: &str| format!("{path_prefix}.{field}");
    let more = ui.make_persistent_id((id, "more"));
    // Something that is under "More" opens it when a search lands there.
    let deep = [
        "rate_control",
        "keyframe_interval_secs",
        "b_frames",
        "custom_args",
    ];
    let sought = focus.is_some_and(|f| deep.iter().any(|d| f == at(d)));
    let mut open = ui
        .data(|d| d.get_temp::<bool>(more))
        .unwrap_or(!e.custom_args.is_empty())
        || sought;
    card(ui, |ui| {
        let info = catalog::find(&e.encoder);
        let tested = matches!(probe, ProbeState::Done(_));
        let failed = tested && !available.iter().any(|i| i.name == e.encoder);
        let (what, ink) = match info {
            _ if failed => (
                "This one didn't pass the test on this PC. Pick another",
                theme::warn(),
            ),
            Some(i) if i.vendor.is_hardware() => (
                "Runs on the graphics card, apart from your game",
                theme::muted(),
            ),
            _ => (
                "Runs on the processor, which your game needs too",
                theme::muted(),
            ),
        };
        row_with(
            ui,
            None,
            &at("encoder"),
            "Encoder",
            what,
            ink,
            focus,
            |ui| {
                pick(
                    ui,
                    (id, "enc"),
                    &format!("{scope} encoder"),
                    &current_label,
                    280.0,
                    |ui| {
                        let mut last_vendor = None;
                        for info in &available {
                            if last_vendor != Some(info.vendor) {
                                let vendor = RichText::new(info.vendor.label());
                                ui.label(
                                    vendor
                                        .font(theme::font_ui(theme::TYPE_SECONDARY))
                                        .color(theme::muted()),
                                );
                                last_vendor = Some(info.vendor);
                            }
                            let on = e.encoder == info.name;
                            let r = ui
                                .selectable_label(on, info.codec.label())
                                .on_hover_text(info.name);
                            if r.clicked() && !on {
                                e.encoder = info.name.to_string();
                            }
                        }
                    },
                );
            },
        );
        let by_quality = matches!(e.rate_control, RateControl::Quality | RateControl::Cqp);
        if let Some(info) = info {
            use ferrous_encode::presets::{encoder_settings, Level};
            let levels: Vec<Level> = [
                Level::Light,
                Level::Balanced,
                Level::MaxQuality,
                Level::Small,
            ]
            .into_iter()
            .filter(|l| *l != Level::Small || by_quality)
            .collect();
            let names: Vec<&str> = levels
                .iter()
                .map(|l| match l {
                    Level::Light => "Lighter",
                    Level::Balanced => "Balanced",
                    Level::MaxQuality => "Best quality",
                    Level::Small => "Small files",
                })
                .collect();
            let on = levels.iter().position(|l| {
                let want = encoder_settings(info, *l);
                e.preset == want.preset
                    && e.b_frames == want.b_frames
                    && (!by_quality || e.quality == want.quality)
            });
            let what = on.map_or("Set by hand", |i| levels[i].blurb());
            row(ui, &at("preset"), "Quality", what, focus, |ui| {
                let salt = format!("{id}-level");
                if let Some(i) = segments(ui, &salt, "Quality profile", &names, on.unwrap_or(9)) {
                    let want = encoder_settings(info, levels[i]);
                    e.preset = want.preset;
                    e.b_frames = want.b_frames;
                    if by_quality {
                        e.quality = want.quality;
                    }
                }
            });
        }
        if by_quality {
            let what = "Lower is a better picture and a bigger file. 18 to 23 is usual";
            row(ui, &at("quality"), "Quality number", what, focus, |ui| {
                let name = format!("{scope} quality");
                crate::kit::slider_inline(
                    ui,
                    &name,
                    &mut e.quality,
                    0..=63,
                    10..=35,
                    crate::kit::Unit::plain(0),
                );
            });
        } else {
            let hour = crate::preflight::per_hour_gb(e.bitrate_kbps, 0);
            let what = if scope == "Recording" {
                format!("About {hour:.0} GB an hour")
            } else {
                let up = (e.bitrate_kbps as f32 * 1.3 / 1000.0).ceil();
                format!("Needs about {up:.0} Mbps of upload")
            };
            row(ui, &at("bitrate_kbps"), "Bitrate", &what, focus, |ui| {
                let most = if scope == "Recording" {
                    100_000
                } else {
                    20_000
                };
                let mbps = crate::kit::Unit {
                    scale: 0.001,
                    decimals: 1,
                    suffix: " Mbps",
                };
                let name = format!("{scope} bitrate");
                crate::kit::slider_inline(
                    ui,
                    &name,
                    &mut e.bitrate_kbps,
                    500..=150_000,
                    1000..=most,
                    mbps,
                );
            });
        }
        let what = "How the bitrate is spent, keyframes and your own FFmpeg options";
        row(ui, "", "More encoder options", what, None, |ui| {
            let words = if open { "Close" } else { "Open" };
            if crate::kit::button(ui, None, words).clicked() {
                open = !open;
            }
        });
        if !open {
            return;
        }
        let what = match e.rate_control {
            RateControl::Cbr => "Steady: what streaming services ask for",
            RateControl::Vbr => "Rises for busy moments",
            RateControl::Quality | RateControl::Cqp => {
                "The file grows with how busy the picture is"
            }
        };
        row(ui, &at("rate_control"), "Rate control", what, focus, |ui| {
            pick(
                ui,
                (id, "rc"),
                &format!("{scope} rate control"),
                e.rate_control.label(),
                230.0,
                |ui| {
                    for rc in RateControl::ALL {
                        ui.selectable_value(&mut e.rate_control, rc, rc.label());
                    }
                },
            );
        });
        if let Some(info) = info.filter(|i| !i.presets.is_empty()) {
            row(
                ui,
                "",
                "Preset",
                "The encoder's own name for how hard it works",
                None,
                |ui| {
                    let shown = if e.preset.is_empty() {
                        info.default_preset
                    } else {
                        e.preset.as_str()
                    }
                    .to_owned();
                    pick(
                        ui,
                        (id, "preset"),
                        &format!("{scope} preset"),
                        &shown,
                        160.0,
                        |ui| {
                            for p in info.presets {
                                ui.selectable_value(&mut e.preset, p.to_string(), *p);
                            }
                        },
                    );
                },
            );
        }
        let what = "2 seconds suits every service";
        row(
            ui,
            &at("keyframe_interval_secs"),
            "Keyframe interval",
            what,
            focus,
            |ui| {
                number(
                    ui,
                    &format!("{scope} keyframe interval"),
                    &mut e.keyframe_interval_secs,
                    1..=10,
                    "s",
                );
            },
        );
        row(ui, &at("b_frames"), "B-frames", "", focus, |ui| {
            number(ui, &format!("{scope} B-frames"), &mut e.b_frames, 0..=4, "");
        });
        row(
            ui,
            &at("custom_args"),
            "Custom FFmpeg options",
            "",
            focus,
            |ui| {
                let name = format!("{scope} custom FFmpeg options");
                text(
                    ui,
                    &name,
                    &mut e.custom_args,
                    "-tune zerolatency",
                    300.0,
                    false,
                );
            },
        );
    });
    ui.data_mut(|d| d.insert_temp(more, open));
    // A preset belongs to the encoder family just chosen: kept when the new encoder knows the name,
    // else its own default. The list of changes then shows both.
    if e.encoder != encoder_before {
        e.preset = preset_after_switch(&e.encoder, &preset_before);
    }
}
