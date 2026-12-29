//! Settings UI pending changes: unsaved settings and change tracking.
//!
//! This file implements the pending changes system: tracking unsaved
//! settings changes, applying them, and reverting. Agents working on
//! settings persistence should read this first.
// Moved verbatim from settings_ui.rs (APP-SPLIT-PLAN-2, commit 2).
use super::*;

impl SettingsWindow {
    /// The pending-changes card: one line while collapsed, the grouped rows when expanded.
    ///
    /// Nothing is written here; the draft is only edited by the buttons, and only Apply reaches the
    /// engine and the profile (as before this panel).
    pub(super) fn pending_bar(&mut self, ui: &mut egui::Ui, changes: &[settings_diff::Change]) {
        if changes.is_empty() {
            return;
        }
        let summary = settings_diff::summary(changes);
        let costly = settings_diff::expensive(changes).len();
        let mut revert: Option<usize> = None;
        let mut revert_all = false;
        let mut jump: Option<String> = None;

        crate::kit::card(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = theme::SPACE_S;
                ui.label(
                    RichText::new("●")
                        .font(theme::font_ui(theme::TYPE_MICRO))
                        .color(theme::warn()),
                );
                ui.label(
                    RichText::new(summary.to_string())
                        .font(theme::font_display(theme::TYPE_BODY))
                        .color(theme::text()),
                );
                if costly > 0 {
                    ui.label(
                        RichText::new(format!("· {costly} with side effects"))
                            .font(theme::font_ui(theme::TYPE_MICRO))
                            .color(theme::warn()),
                    )
                    .on_hover_text(
                        "Expand the list: those rows restart or rebuild something when you apply.",
                    );
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = theme::SPACE_S;
                    if button(
                        ui,
                        "Revert all",
                        Btn::Ghost,
                        true,
                        theme::control_height_compact(),
                        Some(
                            "Restore every value in this list to what it was when Settings was \
                             opened.",
                        ),
                    ) {
                        revert_all = true;
                    }
                    let toggle = if self.show_diff {
                        "Hide list"
                    } else {
                        "Show list"
                    };
                    if button(
                        ui,
                        toggle,
                        Btn::Ghost,
                        true,
                        theme::control_height_compact(),
                        None,
                    ) {
                        self.show_diff = !self.show_diff;
                    }
                });
            });
            ui.add_space(theme::SPACE_XS);
            ui.label(
                RichText::new(
                    "Applies when you press Apply — nothing is written or restarted until then.",
                )
                .font(theme::font_ui(theme::TYPE_MICRO))
                .color(theme::muted()),
            );

            if !self.show_diff {
                return;
            }
            ui.add_space(theme::SPACE_S);
            rule(ui);
            ui.add_space(theme::SPACE_XS);
            if self.show_all_rows {
                egui::ScrollArea::vertical()
                    .id_salt("settings_pending")
                    .max_height(pending_list_height(changes, DIFF_VISIBLE_ROWS))
                    .show(ui, |ui| {
                        pending_rows(ui, changes, usize::MAX, &mut revert, &mut jump);
                    });
            } else {
                pending_rows(ui, changes, DIFF_VISIBLE_ROWS, &mut revert, &mut jump);
                if changes.len() > DIFF_VISIBLE_ROWS {
                    ui.add_space(theme::SPACE_XS);
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if button(
                            ui,
                            &format!("Show all {} changes", changes.len()),
                            Btn::Ghost,
                            true,
                            theme::control_height_compact(),
                            None,
                        ) {
                            self.show_all_rows = true;
                        }
                    });
                }
            }
        });

        if revert_all {
            if let Some(baseline) = self.baseline.as_ref() {
                settings_diff::revert_all(&mut self.draft, baseline);
            }
            self.show_all_rows = false;
        }
        if let Some(index) = revert {
            if let Some(baseline) = self.baseline.as_ref() {
                if let Some(change) = changes.get(index) {
                    settings_diff::revert_change(&mut self.draft, baseline, change);
                }
            }
        }
        if let Some(path) = jump {
            let field = settings_diff::index()
                .iter()
                .find(|field| field.key_path == path || field.paths.iter().any(|p| p == &path));
            let tab = field
                .map(|field| field.section.tab_key().to_string())
                .or_else(|| {
                    changes
                        .iter()
                        .find(|change| change.key_path == path)
                        .map(|change| change.section.tab_key().to_string())
                })
                .unwrap_or_else(|| "general".to_string());
            self.tab = Tab::from_key(&tab);
            self.search.clear();
            if let Some(field) = field {
                self.pending_field = Some((field.key_path.clone(), Instant::now()));
            }
            self.jump_highlight = Some((tab, Instant::now()));
            ui.ctx().request_repaint_after(Duration::from_millis(100));
        }
    }
}

/// The height the collapsed list occupies for `limit` rows: the section labels it shows plus one
/// `control_height()` per row. The expanded scroll box is capped at this, so opening "Show all"
/// changes the dialog by at most the Show-all control (one row) instead of a block of rows.
pub(super) fn pending_list_height(changes: &[settings_diff::Change], limit: usize) -> f32 {
    let mut shown = 0usize;
    let mut groups = 0usize;
    for (_, rows) in settings_diff::grouped(changes) {
        if shown >= limit {
            break;
        }
        groups += 1;
        shown += rows.len().min(limit - shown);
    }
    groups as f32 * (theme::SPACE_XS + LINE_H) + shown as f32 * theme::control_height()
}

/// One section header at a time, then up to `limit` rows across the whole list.
pub(super) fn pending_rows(
    ui: &mut egui::Ui,
    changes: &[settings_diff::Change],
    limit: usize,
    revert: &mut Option<usize>,
    jump: &mut Option<String>,
) {
    let mut shown = 0usize;
    for (section, rows) in settings_diff::grouped(changes) {
        if shown >= limit {
            break;
        }
        ui.add_space(theme::SPACE_XS);
        ui.label(
            RichText::new(section.label().to_uppercase())
                .font(theme::font_ui(theme::TYPE_MICRO))
                .color(theme::faint()),
        );
        for (index, change) in rows {
            if shown >= limit {
                break;
            }
            let (clicked, reverted) = pending_row(ui, change);
            if reverted {
                *revert = Some(index);
            }
            if clicked {
                *jump = Some(change.key_path.clone());
            }
            shown += 1;
        }
    }
}

/// The accessible name of a pending row: the sentence a screen reader reads.
pub(super) fn pending_sentence(change: &settings_diff::Change) -> String {
    format!(
        "{}, {} to {}, applies on OK",
        change.label,
        match (change.before.unit.as_deref(), change.after.unit.as_deref()) {
            (Some(before), Some(after)) if before == after => change
                .before
                .text
                .strip_suffix(before)
                .map(str::trim_end)
                .unwrap_or(&change.before.text),
            _ => &change.before.text,
        },
        change.after.text
    )
}

/// One row is a button (jump to the field) with a revert arrow in the icon column on hover.
pub(super) fn pending_row(ui: &mut egui::Ui, change: &settings_diff::Change) -> (bool, bool) {
    let (rect, response) = ui.allocate_exact_size(
        egui::vec2(ui.available_width(), theme::control_height()),
        egui::Sense::click(),
    );
    // A preset row says why it moved: it follows the encoder family the user picked.
    let response = match preset_row_hover(&change.key_path) {
        Some(why) => response.on_hover_text(why),
        None => response,
    };
    let sentence = pending_sentence(change);
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, sentence.clone()));
    let focused = response.has_focus();
    let activated =
        focused && ui.input(|i| i.key_pressed(egui::Key::Enter) || i.key_pressed(egui::Key::Space));
    if response.hovered() {
        ui.painter().rect_filled(
            rect,
            egui::CornerRadius::same(theme::radius_control() as u8),
            theme::hover_fill(),
        );
    }
    if focused {
        ui.painter().rect_stroke(
            rect,
            egui::CornerRadius::same(theme::radius_control() as u8),
            theme::focus_ring(),
            egui::StrokeKind::Inside,
        );
    }
    // Leave the icon column free for the revert arrow so the row never reflows on hover.
    let content = egui::Rect::from_min_max(
        rect.min,
        egui::pos2(
            rect.right() - theme::icon_column() - theme::SPACE_S,
            rect.bottom(),
        ),
    );
    ui.scope_builder(
        egui::UiBuilder::new()
            .max_rect(content.shrink2(egui::vec2(theme::SPACE_S, 0.0)))
            .layout(egui::Layout::left_to_right(egui::Align::Center)),
        |ui| {
            ui.spacing_mut().item_spacing.x = theme::SPACE_S;
            ui.allocate_ui_with_layout(
                egui::vec2(150.0, theme::control_height() - theme::SPACE_XS * 2.0),
                egui::Layout::left_to_right(egui::Align::Center),
                |ui| {
                    ui.add(
                        egui::Label::new(
                            RichText::new(change.label.as_str())
                                .font(theme::font_ui(theme::TYPE_MICRO))
                                .color(theme::muted()),
                        )
                        .truncate(),
                    )
                },
            );
            value_pill(ui, &change.before, false);
            ui.label(
                RichText::new("→")
                    .font(theme::font_ui(theme::TYPE_MICRO))
                    .color(theme::faint()),
            );
            value_pill(ui, &change.after, true);
            if let Some(hint) = &change.after.hint {
                ui.label(
                    RichText::new(hint)
                        .font(theme::font_ui(theme::TYPE_MICRO))
                        .color(theme::faint()),
                );
            }
            if let Some(cost) = change.cost {
                cost_chip(ui, cost);
            }
        },
    );

    let mut revert = false;
    if response.hovered() || response.has_focus() {
        let revert_rect = egui::Rect::from_center_size(
            egui::pos2(rect.right() - theme::icon_column() / 2.0, rect.center().y),
            egui::vec2(theme::icon_column(), theme::icon_column()),
        );
        if icon_button_at(
            ui,
            revert_rect,
            ("revert", change.key_path.as_str()),
            "↺",
            &format!("Restore {}", change.before.text),
            true,
        ) {
            revert = true;
        }
    }
    let response = match &change.note {
        Some(note) => response.on_hover_text(note),
        None => response,
    };
    (((response.clicked() || activated) && !revert), revert)
}

/// `old` as a bordered muted pill; `new` as a filled accent pill. The unit is a weight smaller.
pub(super) fn value_pill(ui: &mut egui::Ui, value: &settings_diff::FieldValue, filled: bool) {
    let color = if filled {
        theme::accent()
    } else {
        theme::muted()
    };
    let fill = if filled {
        theme::pill_new_fill()
    } else {
        theme::surface()
    };
    let stroke = if filled {
        theme::accent().linear_multiply(0.55)
    } else {
        theme::line_soft()
    };
    let frame = egui::Frame::new()
        .fill(fill)
        .stroke(egui::Stroke::new(1.0, stroke))
        .corner_radius(egui::CornerRadius::same(theme::radius_control() as u8))
        .inner_margin(egui::Margin::symmetric(theme::SPACE_S as i8, 2));
    let inner = frame.show(ui, |ui| {
        ui.spacing_mut().item_spacing.x = theme::SPACE_XS;
        if let Some(keys) = &value.keys {
            for key in keys {
                egui::Frame::new()
                    .fill(fill)
                    .stroke(egui::Stroke::new(1.0, stroke))
                    // Nested radius: the pill's 6 less its 2 px inner margin.
                    .corner_radius(egui::CornerRadius::same(theme::radius_control() as u8 - 2))
                    .inner_margin(egui::Margin::symmetric(theme::SPACE_XS as i8, 1))
                    .show(ui, |ui| {
                        ui.label(
                            RichText::new(key)
                                .font(theme::font_mono(theme::TYPE_MICRO))
                                .color(color),
                        );
                    });
            }
        } else {
            let (main, unit) = split_unit(&value.text, value.unit.as_deref());
            ui.label(
                RichText::new(main)
                    .font(theme::font_mono(theme::TYPE_MICRO))
                    .color(color),
            );
            if let Some(unit) = unit {
                ui.label(
                    RichText::new(unit)
                        .font(theme::font_ui(theme::TYPE_MICRO))
                        .color(color),
                );
            }
        }
    });
    let detail = value.detail.clone().unwrap_or_else(|| value.text.clone());
    inner.response.on_hover_text(detail);
}

pub(super) fn split_unit<'a>(text: &'a str, unit: Option<&str>) -> (&'a str, Option<&'a str>) {
    if let Some(unit) = unit {
        if let Some(main) = text.strip_suffix(unit) {
            let main = main.trim_end();
            return (main, Some(text[main.len()..].trim_start()));
        }
    }
    (text, None)
}

pub(super) fn cost_chip(ui: &mut egui::Ui, cost: settings_diff::Cost) {
    // A warn chip is for a change that stops or restarts something. An in-place change (fps/canvas,
    // Link quality/audio) still says what happens, in the muted chip, because it needs no decision.
    let (fill, stroke, ink) = if cost.interrupts() {
        (
            theme::warn().linear_multiply(0.10),
            theme::warn().linear_multiply(0.40),
            theme::warn(),
        )
    } else {
        (theme::control_fill(), theme::line_soft(), theme::muted())
    };
    egui::Frame::new()
        .fill(fill)
        .stroke(egui::Stroke::new(1.0, stroke))
        .corner_radius(egui::CornerRadius::same(theme::radius_control() as u8))
        .inner_margin(egui::Margin::symmetric(theme::SPACE_S as i8, 1))
        .show(ui, |ui| {
            ui.label(
                RichText::new(cost.label())
                    .font(theme::font_ui(theme::TYPE_MICRO))
                    .color(ink),
            );
        })
        .response
        .on_hover_text(cost.detail());
}
