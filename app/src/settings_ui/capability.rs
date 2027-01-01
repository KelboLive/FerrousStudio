//! Settings UI capability detection: what encoders and features are available.
//!
//! This file detects system capabilities (encoders, GPU features) and reports
//! what's available. Agents working on settings UI or capability detection
//! should read this first.
// Moved verbatim from settings_ui.rs (APP-SPLIT-PLAN-2, commit 2).
use super::*;

/// The fields whose right value depends on the machine: exactly what `Settings::recommended` sets
/// beyond the default and what `Settings::restore_recommended` will move. Everything else is the
/// user's.
pub const RECOMMENDED_FIELDS: [&str; 4] = [
    "stream.encoder.encoder",
    "stream.encoder.preset",
    "record.encoder.encoder",
    "record.encoder.preset",
];

/// The evidence page the capability warning links to.
pub const CAPABILITY_DOC_URL: &str =
    "https://github.com/KelboLive/FerrousStudio/blob/HEAD/docs/HARDWARE-CAPABILITY.md";

/// One recommended field's value, by path (`RECOMMENDED_FIELDS`).
pub(super) fn recommended_value<'a>(settings: &'a Settings, path: &str) -> &'a str {
    match path {
        "stream.encoder.encoder" => &settings.stream.encoder.encoder,
        "stream.encoder.preset" => &settings.stream.encoder.preset,
        "record.encoder.encoder" => &settings.record.encoder.encoder,
        "record.encoder.preset" => &settings.record.encoder.preset,
        _ => "",
    }
}

/// The recommended fields where `draft` differs from what this machine is recommended:
/// `(path, draft value, recommended value)`. Empty when the draft is on the recommendation.
pub fn recommended_diff_rows(
    draft: &Settings,
    facts: &HardwareFacts,
) -> Vec<(String, String, String)> {
    let recommended = Settings::recommended(facts);
    RECOMMENDED_FIELDS
        .iter()
        .filter_map(|path| {
            let current = recommended_value(draft, path);
            let wanted = recommended_value(&recommended, path);
            (current != wanted)
                .then(|| ((*path).to_string(), current.to_string(), wanted.to_string()))
        })
        .collect()
}

/// The header line's text, so the wording (and its singular) is testable.
pub fn recommended_summary(differing: usize) -> String {
    if differing == 1 {
        "Custom setup \u{b7} 1 setting differs from the recommendation".to_string()
    } else {
        format!("Custom setup \u{b7} {differing} settings differ from the recommendation")
    }
}

/// What `Settings::restore_recommended` would change on `draft` (it decides; this only asks).
pub fn reset_changes(draft: &Settings, facts: &HardwareFacts) -> Vec<&'static str> {
    let mut probe = draft.clone();
    Settings::restore_recommended(&mut probe, facts)
}

/// The reset itself: `Settings::restore_recommended` on the draft and nothing else.
pub fn reset_to_recommended(draft: &mut Settings, facts: &HardwareFacts) -> Vec<&'static str> {
    Settings::restore_recommended(draft, facts)
}

/// Whether the reset button is enabled: the machine has to be known (with unknown facts the
/// "recommendation" would be the portable default, a downgrade for an NVIDIA user) and there has to
/// be something still at the default for it to move.
pub fn reset_enabled(draft: &Settings, facts: &HardwareFacts) -> bool {
    !facts.adapter.is_empty() && !reset_changes(draft, facts).is_empty()
}

/// The reset button's hover: the reason it is disabled, or what it would set.
pub fn reset_hover(known: bool, pending: &[&'static str]) -> &'static str {
    if !known {
        "The hardware probe has not reported this PC's graphics adapter yet, so there is no \
         recommendation to restore. This appears once the engine is running."
    } else if pending.is_empty() {
        "Nothing to reset: every recommended field is either already at this machine's \
         recommendation or a value you chose."
    } else {
        "Sets the encoder settings that are still at the portable default. A value you chose is \
         never touched."
    }
}

/// The encoders the draft would actually encode with: the record encoder is the stream's when
/// `same_as_stream` is set.
pub(super) fn effective_encoders(draft: &Settings) -> Vec<&str> {
    let mut out = vec![draft.stream.encoder.encoder.as_str()];
    if !draft.record.same_as_stream && draft.record.encoder.encoder != draft.stream.encoder.encoder
    {
        out.push(draft.record.encoder.encoder.as_str());
    }
    out
}

pub(super) fn worse(a: Capability, b: Capability) -> Capability {
    let rank = |c: &Capability| match c {
        Capability::Ok => 0,
        Capability::Marginal(_) => 1,
        Capability::No(_) => 2,
    };
    if rank(&b) > rank(&a) {
        b
    } else {
        a
    }
}

/// The capability verdict for the draft's canvas and output, as `(what, verdict)`, using every
/// encoder the draft would encode with (the worse of them). Empty while the adapter is unknown: the
/// model would only say "not measured", which is noise before the engine has reported.
pub fn canvas_verdicts(draft: &Settings, facts: &HardwareFacts) -> Vec<(&'static str, Capability)> {
    if facts.adapter.is_empty() {
        return Vec::new();
    }
    let v = &draft.video;
    let encoders = effective_encoders(draft);
    let mut out = Vec::new();
    for (what, (w, h)) in [
        ("Canvas", (v.base_width, v.base_height)),
        ("Output", (v.output_width, v.output_height)),
    ] {
        let mut worst: Option<Capability> = None;
        for encoder in &encoders {
            let verdict = facts.capability(w, h, v.fps, encoder);
            worst = Some(match worst {
                Some(current) => worse(current, verdict),
                None => verdict,
            });
        }
        if let Some(verdict) = worst {
            out.push((what, verdict));
        }
    }
    out
}

/// The warning rows the Video tab shows: one line per canvas/output the model is not `Ok` about,
/// carrying the model's own sentence (which names the number and the file).
#[cfg(test)]
pub fn capability_rows(draft: &Settings, facts: &HardwareFacts) -> Vec<String> {
    let v = &draft.video;
    canvas_verdicts(draft, facts)
        .into_iter()
        .filter_map(|(what, verdict)| {
            let reason = verdict.reason()?;
            let (w, h) = if what == "Canvas" {
                (v.base_width, v.base_height)
            } else {
                (v.output_width, v.output_height)
            };
            Some(format!("{what} {w}x{h} at {} fps: {reason}", v.fps))
        })
        .collect()
}

/// One visible capability warning: a short sentence for the form, and the model's full reason
/// (with its citation and experiment) for the `Details` hover. The raw text never reaches the
/// visible line.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct CapabilityWarning {
    pub(super) sentence: String,
    pub(super) detail: String,
}

/// `libx264` -> `x264`, because the visible warning names the operator's encoder, not the FFmpeg
/// binary. Unknown names pass through unchanged.
pub(super) fn short_encoder(name: &str) -> String {
    match name {
        "libx264" => "x264".into(),
        "libx265" => "x265".into(),
        "libsvtav1" => "SVT-AV1".into(),
        "libaom-av1" => "AOM AV1".into(),
        "h264_nvenc" => "NVENC H.264".into(),
        "hevc_nvenc" => "NVENC HEVC".into(),
        "av1_nvenc" => "NVENC AV1".into(),
        "h264_amf" => "AMF H.264".into(),
        "hevc_amf" => "AMF HEVC".into(),
        "av1_amf" => "AMF AV1".into(),
        "h264_qsv" => "QSV H.264".into(),
        "hevc_qsv" => "QSV HEVC".into(),
        "av1_qsv" => "QSV AV1".into(),
        other => other.to_string(),
    }
}

/// `2560 x 1440 at 60` -> `1440p60`, so the visible warning is one readable sentence.
pub(super) fn short_canvas_size(width: u32, height: u32, fps: u32) -> String {
    match (width, height) {
        (1280, 720) => format!("720p{fps}"),
        (1920, 1080) => format!("1080p{fps}"),
        (2560, 1440) => format!("1440p{fps}"),
        (3840, 2160) => format!("4K{fps}"),
        _ => format!("{width}×{height} at {fps} fps"),
    }
}

/// The form's warnings: at most one per distinct verdict. Canvas and output are combined when
/// their verdicts are identical, so a size change cannot draw the same four-line reason twice.
/// The full model text is in `detail`, for hover.
pub(super) fn capability_warnings(
    draft: &Settings,
    facts: &HardwareFacts,
) -> Vec<CapabilityWarning> {
    if facts.adapter.is_empty() {
        return Vec::new();
    }
    let v = &draft.video;
    let encoders = effective_encoders(draft);
    let encoder_text = encoders
        .iter()
        .map(|enc| short_encoder(enc))
        .collect::<Vec<_>>()
        .join(" / ");
    let software = !encoders.is_empty()
        && encoders.iter().all(|enc| {
            matches!(
                ferrous_core::capability::encoder_class(enc),
                EncoderClass::Software
            )
        });
    let rows: Vec<(&'static str, u32, u32, Capability)> = canvas_verdicts(draft, facts)
        .into_iter()
        .map(|(what, verdict)| {
            let (w, h) = if what == "Canvas" {
                (v.base_width, v.base_height)
            } else {
                (v.output_width, v.output_height)
            };
            (what, w, h, verdict)
        })
        .collect();
    let mut used = vec![false; rows.len()];
    let mut warnings = Vec::new();
    for index in 0..rows.len() {
        if used[index] {
            continue;
        }
        let (what, width, height, verdict) = &rows[index];
        let Some(reason) = verdict.reason() else {
            used[index] = true;
            continue;
        };
        used[index] = true;
        let mut labels = vec![*what];
        for other in index + 1..rows.len() {
            if used[other] || rows[other].1 != *width || rows[other].2 != *height {
                continue;
            }
            if rows[other].3.reason() == Some(reason) {
                labels.push(rows[other].0);
                used[other] = true;
            }
        }
        let label = if labels.len() > 1 {
            "Canvas and output".to_string()
        } else {
            labels[0].to_string()
        };
        let size = short_canvas_size(*width, *height, v.fps);
        let problem = match verdict {
            Capability::No(_) => "is beyond this PC".to_string(),
            _ if software => "will compete with the game for the CPU".to_string(),
            _ => "may not keep up at this size".to_string(),
        };
        warnings.push(CapabilityWarning {
            sentence: format!("{label}: {size} with {encoder_text} {problem}"),
            detail: reason.to_string(),
        });
    }
    warnings
}

impl SettingsWindow {
    /// The recommended encoder pair for this machine. `Settings::restore_recommended` decides what
    /// moves (only values still at the portable default); this only asks it.
    pub(super) fn recommended_card(&mut self, ui: &mut egui::Ui) {
        crate::kit::card(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new("Recommended for this machine")
                        .font(theme::font_display(theme::TYPE_BODY)),
                );
                self.reset_button(ui);
            });
            let pending = if self.facts.adapter.is_empty() {
                "The hardware probe has not reported this PC yet.".to_string()
            } else {
                let changes = reset_changes(&self.draft, &self.facts);
                if changes.is_empty() {
                    "Nothing to reset: every recommended field is already at this machine's \
                     recommendation or a value you chose."
                        .to_string()
                } else {
                    format!(
                        "Would set {} \u{2014} a value you chose is never touched, and the pending \
                         changes above show exactly what will change.",
                        changes.join(", ")
                    )
                }
            };
            ui.label(
                RichText::new(pending)
                    .font(theme::font_ui(theme::TYPE_MICRO))
                    .color(theme::muted()),
            );
        });
    }

    /// The header's answer to "am I on the right path?": how many of the machine-dependent settings
    /// the draft has moved away from the recommendation, with the list on hover and the reset
    /// button beside it. Absent when the draft is on the recommendation (or the PC is not known).
    pub(super) fn recommended_bar(&mut self, ui: &mut egui::Ui) {
        if self.facts.adapter.is_empty() {
            return;
        }
        let rows = recommended_diff_rows(&self.draft, &self.facts);
        if rows.is_empty() {
            return;
        }
        ui.add_space(theme::SPACE_XS);
        // The Video page also draws the "Recommended for this machine" card, which names what
        // the reset would change and owns the action. There, this strip is state only, so the
        // page has one reset affordance rather than two framings of the same one.
        let card_on_page = self.tab == Tab::Video;
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = theme::SPACE_S;
            let label = ui.label(
                RichText::new(recommended_summary(rows.len()))
                    .font(theme::font_ui(theme::TYPE_MICRO))
                    .color(theme::accent2()),
            );
            let mut hover = String::from("Different from what this machine is recommended:\n");
            for (path, current, wanted) in &rows {
                let name = crate::settings_diff::name_of(path);
                hover.push_str(&format!(
                    "\u{2022} {name}: {current} (recommended {wanted})\n"
                ));
            }
            if !card_on_page {
                hover.push_str(
                    "\nReset to recommended fills in the settings still at their default; a value \
                     you chose stays.",
                );
            }
            label.on_hover_text(hover);
            if !card_on_page {
                self.reset_button(ui);
            }
        });
    }

    /// The capability warning rows for the draft's canvas and output. Nothing is shown while the
    /// adapter is unknown, and nothing blocks Apply.
    pub(super) fn capability_warning(&mut self, ui: &mut egui::Ui) {
        let warnings = capability_warnings(&self.draft, &self.facts);
        let width = ui.available_width();
        // Reserve two short lines even with nothing to say: the verdict is recomputed from the
        // draft every frame, and typing a size must not move the recommended card below it.
        let slot_h = LINE_H * 2.0 + theme::SPACE_XS;
        ui.allocate_ui_with_layout(
            egui::vec2(width, slot_h),
            egui::Layout::top_down(egui::Align::Min),
            |ui| {
                ui.set_width(width);
                for warning in warnings {
                    ui.horizontal_wrapped(|ui| {
                        ui.label(RichText::new("\u{26a0}").color(theme::warn()));
                        let sentence = ui.add(
                            egui::Label::new(
                                RichText::new(&warning.sentence)
                                    .font(theme::font_ui(theme::TYPE_MICRO))
                                    .color(theme::warn()),
                            )
                            .wrap(),
                        );
                        sentence.on_hover_text(&warning.detail);
                        let details = ui.label(
                            RichText::new("Details")
                                .font(theme::font_ui(theme::TYPE_MICRO))
                                .color(theme::muted())
                                .underline(),
                        );
                        details.on_hover_text(&warning.detail);
                        // The model's reason names the evidence file; this opens the page that
                        // holds the whole matrix and every source.
                        ui.hyperlink_to(
                            RichText::new("evidence")
                                .font(theme::font_ui(theme::TYPE_MICRO))
                                .color(theme::muted()),
                            CAPABILITY_DOC_URL,
                        );
                    });
                }
            },
        );
    }

    /// The one recommended action: `Settings::restore_recommended` on the draft. Disabled, with the
    /// reason in its hover, when the machine is unknown or there is nothing left at the default.
    pub(super) fn reset_button(&mut self, ui: &mut egui::Ui) -> bool {
        let known = !self.facts.adapter.is_empty();
        let pending = if known {
            reset_changes(&self.draft, &self.facts)
        } else {
            Vec::new()
        };
        let clicked = button(
            ui,
            "Reset to recommended",
            Btn::Secondary,
            reset_enabled(&self.draft, &self.facts),
            theme::control_height_compact(),
            Some(reset_hover(known, &pending)),
        );
        if clicked {
            let changed = reset_to_recommended(&mut self.draft, &self.facts);
            log::info!(
                "settings: restored the recommended encoder settings ({})",
                if changed.is_empty() {
                    "nothing to change".to_string()
                } else {
                    changed.join(", ")
                }
            );
            return true;
        }
        false
    }
}

#[cfg(test)]
mod recommendation_tests {
    use super::*;
    use crate::settings_diff::{diff, Baseline};
    use ferrous_core::{GpuVendor, Settings};

    /// The measured gaming PC (`docs/HARDWARE.md`): NVIDIA's encoder present, so the recommendation
    /// is `h264_nvenc` p5 rather than the portable x264 pair.
    fn nvenc() -> HardwareFacts {
        HardwareFacts {
            nvenc: true,
            adapter: "GPU: NVIDIA GeForce RTX 4070 Ti SUPER (Dx12)".into(),
            vendor: GpuVendor::Nvidia,
        }
    }

    fn diff_paths(before: &Settings, after: &Settings) -> Vec<String> {
        let base = Baseline::capture(before);
        let mut paths: Vec<String> = diff(&base, after)
            .iter()
            .flat_map(|change| change.paths.clone())
            .collect();
        paths.sort();
        paths
    }

    /// A default (portable) draft reset for this machine becomes the recommended profile, and the
    /// pending-changes panel shows exactly the four leaves that moved.
    #[test]
    fn the_reset_produces_the_recommended_values_and_rows() {
        let facts = nvenc();
        let mut draft = Settings::default();
        let before = draft.clone();
        let changed = reset_to_recommended(&mut draft, &facts);
        assert_eq!(changed, vec!["stream.encoder", "record.encoder"]);
        assert_eq!(draft, Settings::recommended(&facts));
        assert_eq!(
            diff_paths(&before, &draft),
            vec![
                "record.encoder.encoder",
                "record.encoder.preset",
                "stream.encoder.encoder",
                "stream.encoder.preset",
            ],
            "the pending panel must show exactly the reset's rows and nothing else"
        );
    }

    /// The core function already refuses to touch a chosen value; the dialog must not work around
    /// it. A user who picked HEVC for the stream keeps it, and only the recording pair moves.
    #[test]
    fn a_chosen_encoder_survives_the_reset() {
        let facts = nvenc();
        let mut draft = Settings::default();
        draft.stream.encoder.encoder = "hevc_nvenc".into();
        draft.stream.encoder.preset = "p7".into();
        let before = draft.clone();
        let changed = reset_to_recommended(&mut draft, &facts);
        assert_eq!(changed, vec!["record.encoder"]);
        assert_eq!(
            (
                draft.stream.encoder.encoder.as_str(),
                draft.stream.encoder.preset.as_str()
            ),
            ("hevc_nvenc", "p7"),
            "a value the user chose is never touched"
        );
        assert_eq!(draft.record.encoder.encoder, "h264_nvenc");
        let rows = diff_paths(&before, &draft);
        assert!(
            rows.iter().all(|p| p.starts_with("record.encoder.")),
            "{rows:?}"
        );
        assert!(!rows.is_empty());
    }

    /// The warning is the model's sentence (which names the evidence) for the canvas and for the
    /// output, appears at Marginal and No, and disappears at Ok.
    #[test]
    fn the_warning_is_the_models_sentence_for_canvas_and_output() {
        let facts = nvenc();
        let mut draft = Settings::recommended(&facts);
        assert!(
            capability_rows(&draft, &facts).is_empty(),
            "1080p60 NVENC is Ok"
        );

        // Canvas 1440p60 on x264: Marginal, with the software-encoding reason.
        draft.stream.encoder.encoder = "libx264".into();
        draft.stream.encoder.preset = "veryfast".into();
        draft.video.base_width = 2560;
        draft.video.base_height = 1440;
        let rows = capability_rows(&draft, &facts);
        assert_eq!(rows.len(), 1, "{rows:?}");
        assert!(
            rows[0].starts_with("Canvas 2560x1440 at 60 fps: "),
            "{}",
            rows[0]
        );
        assert!(
            rows[0].contains("APP-ERIC.md"),
            "the model cites its rule: {}",
            rows[0]
        );
        assert!(rows[0].contains("x264"), "{}", rows[0]);

        // Output 4K60 on x264: No, with the 4K-software sentence.
        draft.video.output_width = 3840;
        draft.video.output_height = 2160;
        let rows = capability_rows(&draft, &facts);
        let output = rows
            .iter()
            .find(|row| row.starts_with("Output 3840x2160 at 60 fps: "))
            .unwrap_or_else(|| panic!("no output row: {rows:?}"));
        assert!(output.contains("4K60"), "{output}");

        // Back to the recommendation: nothing to say.
        let draft = Settings::recommended(&facts);
        assert!(capability_rows(&draft, &facts).is_empty());

        // An unknown machine says nothing: the model would only say "unmeasured", which is noise
        // before the engine has reported.
        assert!(capability_rows(&Settings::default(), &HardwareFacts::unknown()).is_empty());
    }

    /// The form shows one readable sentence, combines identical canvas/output verdicts, and keeps
    /// the raw model text (paths, backticks, experiment) behind the `Details` hover.
    #[test]
    fn warnings_are_one_sentence_and_deduplicated() {
        let facts = nvenc();
        let mut draft = Settings::recommended(&facts);
        draft.stream.encoder.encoder = "libx264".into();
        draft.stream.encoder.preset = "veryfast".into();
        draft.record.same_as_stream = true;
        draft.video.base_width = 2560;
        draft.video.base_height = 1440;
        draft.video.output_width = 2560;
        draft.video.output_height = 1440;

        let warnings = capability_warnings(&draft, &facts);
        assert_eq!(warnings.len(), 1, "{warnings:?}");
        assert_eq!(
            warnings[0].sentence,
            "Canvas and output: 1440p60 with x264 will compete with the game for the CPU"
        );
        assert!(!warnings[0].sentence.contains('`'));
        assert!(!warnings[0].sentence.contains("tools/"));
        assert!(!warnings[0].sentence.contains("ESTIMATE"));
        assert!(!warnings[0].sentence.contains("APP-ERIC.md"));
        // The full citation and the experiment still exist, but only on hover.
        assert!(
            warnings[0].detail.contains("ESTIMATE"),
            "{}",
            warnings[0].detail
        );
        assert!(
            warnings[0].detail.contains("APP-ERIC.md"),
            "{}",
            warnings[0].detail
        );

        // A different output size is a different verdict and must stay its own row.
        draft.video.output_width = 3840;
        draft.video.output_height = 2160;
        let warnings = capability_warnings(&draft, &facts);
        assert_eq!(warnings.len(), 2, "{warnings:?}");
        assert!(warnings[0].sentence.starts_with("Canvas: 1440p60 "));
        assert!(warnings[1].sentence.starts_with("Output: 4K60 "));

        // The recommendation is quiet, and so is an unprobed machine.
        let recommended = Settings::recommended(&facts);
        assert!(capability_warnings(&recommended, &facts).is_empty());
        assert!(capability_warnings(&Settings::default(), &HardwareFacts::unknown()).is_empty());
    }

    /// The header's count, singular included, and the list behind it.
    #[test]
    fn the_summary_counts_and_lists_the_differences() {
        let facts = nvenc();
        let mut draft = Settings::recommended(&facts);
        assert!(recommended_diff_rows(&draft, &facts).is_empty());
        assert_eq!(
            recommended_summary(1),
            "Custom setup \u{b7} 1 setting differs from the recommendation"
        );
        assert_eq!(
            recommended_summary(3),
            "Custom setup \u{b7} 3 settings differ from the recommendation"
        );

        draft.stream.encoder.preset = "p7".into();
        let rows = recommended_diff_rows(&draft, &facts);
        assert_eq!(rows.len(), 1);
        assert_eq!(
            rows[0],
            (
                "stream.encoder.preset".to_string(),
                "p7".to_string(),
                "p5".to_string()
            )
        );

        // Both outputs moved: four rows, and the count says so.
        draft.record.encoder.encoder = "hevc_nvenc".into();
        draft.record.encoder.preset = "p7".into();
        draft.stream.encoder.encoder = "libx264".into();
        assert_eq!(recommended_diff_rows(&draft, &facts).len(), 4);
    }

    /// The button is disabled when there is nothing left at the default, and while the machine is
    /// unknown (the "recommendation" would be the portable default, a downgrade for an NVIDIA user).
    #[test]
    fn the_reset_button_is_disabled_when_there_is_nothing_to_reset() {
        let facts = nvenc();
        assert!(!reset_enabled(&Settings::recommended(&facts), &facts));
        assert!(reset_enabled(&Settings::default(), &facts));
        assert!(!reset_enabled(
            &Settings::default(),
            &HardwareFacts::unknown()
        ));
        assert!(
            !reset_hover(false, &[]).contains("Already"),
            "an unknown machine explains the probe, not 'nothing to reset'"
        );
        assert!(reset_hover(false, &[]).contains("has not reported"));
        assert!(reset_hover(true, &[]).contains("Nothing to reset"));
        assert!(reset_hover(true, &["stream.encoder"]).contains("never touched"));
    }

    /// Switching the encoder takes the preset with it: the two families do not share preset names.
    #[test]
    fn switching_the_encoder_rewrites_the_preset() {
        // NVENC -> x264 (the bug: `p5` is not a name x264 knows, so FFmpeg refused the recording).
        assert_eq!(preset_after_switch("libx264", "p5"), "veryfast");
        // x264 -> NVENC (`veryfast` is not a name NVENC knows).
        assert_eq!(preset_after_switch("h264_nvenc", "veryfast"), "p5");
        // A name the new encoder lists is kept, even when it is not that encoder's default.
        assert_eq!(preset_after_switch("libx265", "veryfast"), "veryfast");
        assert_eq!(preset_after_switch("h264_qsv", "medium"), "medium");
        assert_eq!(preset_after_switch("hevc_nvenc", "p7"), "p7");
        // Empty means "the encoder's default": nothing to rewrite.
        assert_eq!(preset_after_switch("h264_nvenc", ""), "");
        // An encoder with no presets at all drops the stale name to its (empty) default.
        assert_eq!(preset_after_switch("h264_d3d12va", "p5"), "");
        // An encoder this build does not know: no opinion.
        assert_eq!(preset_after_switch("some_new_encoder", "p5"), "p5");
    }

    /// The panel shows the switch as two rows, through the same diff the rest of the dialog uses.
    #[test]
    fn the_switch_is_two_pending_rows() {
        let facts = nvenc();
        let before = Settings::recommended(&facts); // h264_nvenc / p5
        let mut after = before.clone();
        after.stream.encoder.encoder = "libx264".into();
        after.stream.encoder.preset = preset_after_switch("libx264", &before.stream.encoder.preset);
        assert_eq!(after.stream.encoder.preset, "veryfast");
        assert_eq!(
            diff_paths(&before, &after),
            vec!["stream.encoder.encoder", "stream.encoder.preset"]
        );
        // The preset row explains itself; the encoder row does not need to.
        assert!(preset_row_hover("stream.encoder.preset").is_some());
        assert!(preset_row_hover("stream.encoder.encoder").is_none());
        assert!(preset_row_hover("record.encoder.preset").is_some());
        // The same for the recording encoder.
        let mut after = before.clone();
        after.record.encoder.encoder = "libx264".into();
        after.record.encoder.preset = preset_after_switch("libx264", &before.record.encoder.preset);
        assert_eq!(
            diff_paths(&before, &after),
            vec!["record.encoder.encoder", "record.encoder.preset"]
        );
    }

    /// The core's preset table mirrors the catalog (core cannot depend on `ferrous-encode`), so it is
    /// checked against the real one here, where both are in scope.
    #[test]
    fn the_core_preset_table_matches_the_encoder_catalog() {
        for info in ferrous_encode::catalog::ENCODERS {
            let family = ferrous_core::preset_family(info.name)
                .unwrap_or_else(|| panic!("{} is not in core's preset table", info.name));
            assert_eq!(family.presets, info.presets, "{} presets", info.name);
            assert_eq!(family.default, info.default_preset, "{} default", info.name);
        }
        for family in ferrous_core::PRESET_FAMILIES {
            for encoder in family.encoders {
                assert!(
                    ferrous_encode::catalog::find(encoder).is_some(),
                    "{encoder} is in core's table but not the catalog"
                );
            }
        }
    }

    /// Every quality profile the picker offers writes a preset its encoder lists (or empty for an
    /// encoder with no presets), so the picker cannot create a mismatched pair either.
    #[test]
    fn every_quality_profile_preset_is_listed_by_its_encoder() {
        for info in ferrous_encode::catalog::ENCODERS {
            for level in ferrous_encode::presets::Level::ALL {
                let want = ferrous_encode::presets::encoder_settings(info, level);
                assert_eq!(want.encoder, info.name);
                assert!(
                    want.preset.is_empty() || info.presets.contains(&want.preset.as_str()),
                    "{} {} -> {}",
                    info.name,
                    level.label(),
                    want.preset
                );
            }
        }
    }
}
