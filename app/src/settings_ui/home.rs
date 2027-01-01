//! Settings UI home page: the main settings landing page.
//!
//! This file implements the home page of the settings UI: quick links,
//! status overview, and navigation to other settings pages. Agents working
//! on the settings home page should read this first.
// Moved verbatim from settings_ui.rs (APP-SPLIT-PLAN-2, commit 2).
use super::*;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct HomeRow {
    pub(super) label: &'static str,
    pub(super) value: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct HomeCard {
    pub(super) title: &'static str,
    pub(super) open: Tab,
    pub(super) rows: Vec<HomeRow>,
}

pub(super) fn encoder_summary(encoder: &EncoderSettings) -> String {
    let name = catalog::find(&encoder.encoder)
        .map(|info| info.display_name())
        .unwrap_or_else(|| encoder.encoder.clone());
    let rate = match encoder.rate_control {
        RateControl::Cbr | RateControl::Vbr => {
            format!(
                "{} · {} kbps",
                encoder.rate_control.label(),
                encoder.bitrate_kbps
            )
        }
        RateControl::Quality | RateControl::Cqp => format!(
            "{} · {}{}",
            encoder.rate_control.label(),
            if encoder.rate_control == RateControl::Quality {
                "CRF/CQ "
            } else {
                "QP "
            },
            encoder.quality
        ),
    };
    format!("{name} · {rate}")
}

pub(super) fn capability_summary(draft: &Settings, facts: &HardwareFacts) -> String {
    if facts.adapter.is_empty() {
        return "Not measured yet".into();
    }
    canvas_verdicts(draft, facts)
        .into_iter()
        .map(|(what, verdict)| {
            let (w, h) = if what == "Canvas" {
                (draft.video.base_width, draft.video.base_height)
            } else {
                (draft.video.output_width, draft.video.output_height)
            };
            let verdict = match verdict {
                Capability::Ok => "Ok",
                Capability::Marginal(_) => "Marginal",
                Capability::No(_) => "No",
            };
            format!("{w}×{h} {verdict}")
        })
        .collect::<Vec<_>>()
        .join(" · ")
}

pub(super) fn device_label(device: &Option<String>, enabled: bool) -> String {
    if !enabled {
        "Off".into()
    } else {
        device.clone().unwrap_or_else(|| "Default device".into())
    }
}

pub(super) fn track_summary(mask: u32) -> String {
    let tracks: Vec<String> = (0..6)
        .filter(|bit| mask & (1 << bit) != 0)
        .map(|bit| format!("Track {}", bit + 1))
        .collect();
    if tracks.is_empty() {
        "None".into()
    } else {
        tracks.join(", ")
    }
}

/// The Home page's four cards, read live from the draft and `HardwareFacts`. Pure so a test can
/// prove a changed setting reaches the card rather than a hard-coded example.
pub(super) fn home_cards(draft: &Settings, facts: &HardwareFacts) -> Vec<HomeCard> {
    let adapter = if facts.adapter.is_empty() {
        "Not probed yet".to_string()
    } else {
        facts
            .adapter
            .trim_start_matches("GPU: ")
            .trim_end_matches(" (Dx12)")
            .to_string()
    };
    let record_encoder = draft.effective_record_encoder();
    vec![
        HomeCard {
            title: "Hardware",
            open: Tab::Video,
            rows: vec![
                HomeRow {
                    label: "GPU",
                    value: adapter,
                },
                HomeRow {
                    label: "Encoder",
                    value: encoder_summary(&draft.stream.encoder),
                },
                HomeRow {
                    label: "Capability",
                    value: capability_summary(draft, facts),
                },
                HomeRow {
                    label: "Encoder API",
                    value: if facts.nvenc {
                        "NVENC available".into()
                    } else if facts.adapter.is_empty() {
                        "Not probed yet".into()
                    } else {
                        "NVENC not detected".into()
                    },
                },
            ],
        },
        HomeCard {
            title: "Output",
            open: Tab::Stream,
            rows: vec![
                HomeRow {
                    label: "Canvas",
                    value: match draft.output {
                        OutputMode::Landscape => format!(
                            "{} × {} · {} fps",
                            draft.video.base_width, draft.video.base_height, draft.video.fps
                        ),
                        OutputMode::Vertical => match draft.video.vertical {
                            Some((w, h)) => format!("{w} × {h} · {} fps", draft.video.fps),
                            None => "Vertical canvas off".to_string(),
                        },
                        OutputMode::Both => match draft.video.vertical {
                            Some((w, h)) => format!(
                                "{} × {} + {w} × {h} · {} fps",
                                draft.video.base_width, draft.video.base_height, draft.video.fps
                            ),
                            None => format!(
                                "{} × {} · {} fps",
                                draft.video.base_width, draft.video.base_height, draft.video.fps
                            ),
                        },
                    },
                },
                HomeRow {
                    label: "Stream",
                    value: format!(
                        "{} · {}",
                        draft.stream.service,
                        encoder_summary(&draft.stream.encoder)
                    ),
                },
                HomeRow {
                    label: "Recording",
                    value: format!(
                        "{} · {}",
                        draft.record.format.extension().to_uppercase(),
                        encoder_summary(record_encoder)
                    ),
                },
                HomeRow {
                    label: "Replay",
                    value: format!(
                        "{} s · {}",
                        draft.replay.seconds,
                        draft.replay.format.extension().to_uppercase()
                    ),
                },
            ],
        },
        HomeCard {
            title: "Audio",
            open: Tab::Audio,
            rows: vec![
                HomeRow {
                    label: "Desktop",
                    value: device_label(&draft.audio.desktop_device, draft.audio.desktop_enabled),
                },
                HomeRow {
                    label: "Microphone",
                    value: device_label(&draft.audio.mic_device, draft.audio.mic_enabled),
                },
                HomeRow {
                    label: "Stream track",
                    value: format!("Track {}", draft.stream.audio_track + 1),
                },
                HomeRow {
                    label: "Record tracks",
                    value: track_summary(draft.record.audio_tracks),
                },
            ],
        },
        HomeCard {
            title: "Files & updates",
            open: Tab::Advanced,
            rows: vec![
                HomeRow {
                    label: "Recordings",
                    value: draft.record.folder.display().to_string(),
                },
                HomeRow {
                    label: "Format",
                    value: draft.record.format.extension().to_uppercase(),
                },
                HomeRow {
                    label: "Updates",
                    value: if draft.ui.check_updates {
                        "Check on launch".into()
                    } else {
                        "Manual only".into()
                    },
                },
                HomeRow {
                    label: "Profile",
                    value: format!("Default · schema v{}", draft.schema_version.max(1)),
                },
            ],
        },
    ]
}

/// One Home card: title and Open on the header row, then a two-column key/value grid. The Open
/// affordance is a normal button (centred label, 12 pt inset); it returns true when clicked.
pub(super) fn home_card(ui: &mut egui::Ui, card: &HomeCard, width: f32) -> bool {
    let mut open = false;
    crate::kit::card(ui, |ui| {
        // The Grid cell that holds a card is a horizontal parent; without our own vertical, every
        // row would be laid out side by side.
        ui.vertical(|ui| {
            ui.set_width((width - 28.0).max(120.0));
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = theme::SPACE_S;
                ui.label(
                    RichText::new(card.title)
                        .font(theme::font_display(theme::TYPE_TITLE))
                        .color(theme::text()),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let name = format!("Open the {} page", card.title);
                    if button_named(
                        ui,
                        "Open",
                        Some(&name),
                        Btn::Ghost,
                        true,
                        theme::control_height_compact(),
                        Some(&format!("Go to the {} page.", card.title)),
                    ) {
                        open = true;
                    }
                });
            });
            ui.add_space(theme::SPACE_XS);
            // Manual rows, not a Grid: a wrapping value inside a Grid asks for its full
            // single-line width during measurement and can inflate the whole card. Here the label
            // column is exactly `LABEL_W` wide and the value gets the remaining width.
            for row in &card.rows {
                ui.horizontal_top(|ui| {
                    ui.spacing_mut().item_spacing.x = theme::SPACE_M;
                    ui.allocate_ui_with_layout(
                        egui::vec2(LABEL_W, LINE_H),
                        egui::Layout::left_to_right(egui::Align::Center),
                        |ui| {
                            ui.set_width(LABEL_W);
                            ui.add(
                                egui::Label::new(
                                    RichText::new(row.label)
                                        .font(theme::font_ui(theme::TYPE_BODY))
                                        .color(theme::muted()),
                                )
                                .truncate(),
                            );
                        },
                    );
                    ui.vertical(|ui| {
                        ui.set_width(ui.available_width());
                        ui.add(
                            egui::Label::new(
                                RichText::new(&row.value)
                                    .font(theme::font_ui(theme::TYPE_BODY))
                                    .color(theme::text()),
                            )
                            .wrap(),
                        );
                    });
                });
            }
        });
    });
    open
}

/// One Home preset card. The reason line is reserved at two lines so choosing a preset never
/// reflows the row.
pub(super) fn preset_card(ui: &mut egui::Ui, preset: &presets::Preset, width: f32) -> bool {
    let mut clicked = false;
    let top = egui::Layout::top_down(egui::Align::Min);
    ui.allocate_ui_with_layout(egui::vec2(width, 0.0), top, |ui| {
    ui.set_width(width);
    crate::kit::card(ui, |ui| {
        ui.vertical(|ui| {
            ui.set_width((width - 28.0).max(120.0));
            ui.label(
                RichText::new(preset.name)
                    .font(theme::font_display(theme::TYPE_BODY))
                    .color(theme::text()),
            );
            ui.add_space(theme::SPACE_XS);
            ui.allocate_ui_with_layout(
                egui::vec2(ui.available_width(), LINE_H * 3.0),
                egui::Layout::left_to_right(egui::Align::Min),
                |ui| {
                    ui.add(
                        egui::Label::new(
                            RichText::new(preset.summary)
                                .font(theme::font_ui(theme::TYPE_MICRO))
                                .color(theme::muted()),
                        )
                        .wrap(),
                    );
                },
            );
            ui.add_space(theme::SPACE_XS);
            let name = format!("Preview {}", preset.name);
            if button_named(
                ui,
                "Preview changes",
                Some(&name),
                Btn::Ghost,
                true,
                theme::control_height_compact(),
                Some("Writes the preset's fields into the draft. Nothing is applied until you press Apply."),
            ) {
                clicked = true;
            }
        });
    });
    });
    clicked
}

impl SettingsWindow {
    /// Home: the recommendation banner, four live cards, then the presets row. Every value is read
    /// from the draft and `HardwareFacts`; none of it is an example string.
    pub(super) fn home_page(&mut self, ui: &mut egui::Ui) {
        self.home_recommendation(ui);
        ui.add_space(theme::SPACE_M);
        let cards = home_cards(&self.draft, &self.facts);
        let gap = theme::SPACE_M;
        let two_up = ui.available_width() >= 900.0;
        let card_w = if two_up {
            (ui.available_width() - gap) / 2.0
        } else {
            ui.available_width()
        };
        let mut open_page = None;
        let columns = if two_up { 2 } else { 1 };
        egui::Grid::new("home_cards")
            .num_columns(columns)
            .spacing([gap, gap])
            .show(ui, |ui| {
                for (index, card) in cards.iter().enumerate() {
                    if home_card(ui, card, card_w) {
                        open_page = Some(card.open);
                    }
                    if (index + 1) % columns == 0 {
                        ui.end_row();
                    }
                }
            });
        if let Some(page) = open_page {
            self.tab = page;
        }
        ui.add_space(theme::SPACE_L);
        self.home_presets(ui);
    }

    /// The recommendation banner. It names the field and both values, and Review stages the
    /// recommended values in the draft so the pending panel shows exactly what would change.
    pub(super) fn home_recommendation(&mut self, ui: &mut egui::Ui) {
        let rows = recommended_diff_rows(&self.draft, &self.facts);
        if rows.is_empty() {
            return;
        }
        let title = if rows.len() == 1 {
            "1 setting differs from the recommendation".to_string()
        } else {
            format!("{} settings differ from the recommendation", rows.len())
        };
        let detail = rows
            .iter()
            .map(|(path, current, wanted)| {
                let name = settings_diff::name_of(path);
                format!("{name}: {current} (recommended {wanted})")
            })
            .collect::<Vec<_>>()
            .join("  ·  ");
        let frame = egui::Frame::new()
            .fill(theme::warn().linear_multiply(0.10))
            .stroke(egui::Stroke::new(1.0, theme::warn().linear_multiply(0.40)))
            .corner_radius(egui::CornerRadius::same(theme::radius_card() as u8))
            .inner_margin(egui::Margin::same(theme::SPACE_M as i8));
        frame.show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = theme::SPACE_S;
                ui.label(
                    RichText::new(title)
                        .font(theme::font_display(theme::TYPE_BODY))
                        .color(theme::text()),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if button(
                        ui,
                        "Review",
                        Btn::Ghost,
                        true,
                        theme::control_height_compact(),
                        Some("Stage the recommended values and show them in the pending-changes list."),
                    ) {
                        reset_to_recommended(&mut self.draft, &self.facts);
                        self.show_diff = true;
                    }
                });
            });
            ui.label(
                RichText::new(detail)
                    .font(theme::font_ui(theme::TYPE_MICRO))
                    .color(theme::warn()),
            );
        });
    }

    /// The presets row below the Home cards. A preset writes its declared fields into the draft
    /// only; the pending panel and Apply still decide when anything is saved.
    pub(super) fn home_presets(&mut self, ui: &mut egui::Ui) {
        title(ui, "Quick presets");
        let width = ui.available_width();
        let gap = theme::SPACE_S;
        let count = presets::all().len().max(1);
        // Fit as many preset cards as the width honestly allows, up to the number that exists:
        // the whole row is visible at 100 % on a 1280-wide window, and wraps (still scrollable)
        // only when the interface scale makes it narrower.
        let columns: usize = (((width + gap) / (150.0 + gap)).floor() as usize).clamp(1, count);
        let card_w = (width - gap * (columns.saturating_sub(1) as f32)) / columns as f32;
        let mut chosen: Option<&'static str> = None;
        for row in presets::all().chunks(columns) {
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = gap;
                for preset in row {
                    if preset_card(ui, preset, card_w) {
                        chosen = Some(preset.id);
                    }
                }
            });
            ui.add_space(theme::SPACE_S);
        }
        if let Some(id) = chosen {
            self.preset_id = Some(id);
            if let Some(preset) = presets::find(id) {
                self.draft = preset.applied(&self.draft);
                ui.ctx().request_repaint();
            }
        }
    }
}
