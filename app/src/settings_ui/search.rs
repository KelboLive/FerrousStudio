//! Settings search functionality.
//!
//! This module handles settings search functionality.

// Moved verbatim from settings_ui.rs (APP-SPLIT-PLAN-2, commit 1).
use super::*;

/// Cross-tab results: `Section · Label` plus the value formatted by the diff panel's formatter.
pub(super) fn search_results_ui(
    ui: &mut egui::Ui,
    results: &settings_diff::SearchResults<'_>,
    query: &str,
    selected: usize,
    chosen: &mut Option<settings_diff::Field>,
) {
    if results.hits.is_empty() {
        ui.add_space(theme::SPACE_M);
        ui.label(
            RichText::new(format!("Nothing matching '{query}'"))
                .font(theme::font_ui(theme::TYPE_BODY))
                .color(theme::muted()),
        );
        if let Some(suggestion) = results.suggestion {
            ui.add_space(theme::SPACE_XS);
            ui.label(
                RichText::new(format!("Did you mean {}?", suggestion.label))
                    .font(theme::font_ui(theme::TYPE_MICRO))
                    .color(theme::text()),
            );
        }
        ui.add_space(theme::SPACE_S);
        ui.label(
            RichText::new("Try a shorter word, or a value like 1440p, mkv or nvenc.")
                .font(theme::font_ui(theme::TYPE_MICRO))
                .color(theme::faint()),
        );
        return;
    }

    ui.add_space(theme::SPACE_XS);
    ui.label(
        RichText::new(format!(
            "{} matching setting{}",
            results.hits.len(),
            if results.hits.len() == 1 { "" } else { "s" }
        ))
        .font(theme::font_ui(theme::TYPE_MICRO))
        .color(theme::faint()),
    );
    // Rows use the pending panel's height and rhythm: the same left inset, the same
    // label/value split and the same 2 px accent rail on the selected row.
    for (index, hit) in results.hits.iter().enumerate() {
        let (rect, response) = ui.allocate_exact_size(
            egui::vec2(ui.available_width(), theme::control_height()),
            egui::Sense::click(),
        );
        response.widget_info(|| {
            egui::WidgetInfo::labeled(
                egui::Role::Button,
                true,
                format!(
                    "{} · {}, {}",
                    hit.field.section.label(),
                    hit.field.short_label(),
                    hit.value
                ),
            )
        });
        let is_selected = index == selected;
        if is_selected {
            ui.painter().rect_filled(
                rect,
                egui::CornerRadius::same(theme::radius_control() as u8),
                theme::selected_fill(),
            );
            theme::selection_rail(ui.painter(), rect, theme::radius_control(), theme::accent());
        } else if response.hovered() {
            ui.painter().rect_filled(
                rect,
                egui::CornerRadius::same(theme::radius_control() as u8),
                theme::hover_fill(),
            );
        }
        if response.has_focus() {
            ui.painter().rect_stroke(
                rect,
                egui::CornerRadius::same(theme::radius_control() as u8),
                theme::focus_ring(),
                egui::StrokeKind::Inside,
            );
        }
        if is_selected {
            // Keep the keyboard's selection visible when the list is longer than the pane.
            response.scroll_to_me(Some(egui::Align::Center));
        }
        ui.scope_builder(
            egui::UiBuilder::new()
                .max_rect(rect.shrink2(egui::vec2(theme::SPACE_M, 0.0)))
                .layout(egui::Layout::left_to_right(egui::Align::Center)),
            |ui| {
                ui.spacing_mut().item_spacing.x = theme::SPACE_M;
                ui.allocate_ui_with_layout(
                    egui::vec2(300.0, theme::control_height() - 4.0),
                    egui::Layout::left_to_right(egui::Align::Center),
                    |ui| {
                        ui.add(
                            egui::Label::new(
                                RichText::new(format!(
                                    "{} · {}",
                                    hit.field.section.label(),
                                    hit.field.short_label()
                                ))
                                .font(theme::font_display(theme::TYPE_BODY))
                                .color(theme::text()),
                            )
                            .truncate(),
                        )
                    },
                );
                ui.label(
                    RichText::new(&hit.value)
                        .font(theme::font_mono(theme::TYPE_MICRO))
                        .color(theme::muted()),
                );
            },
        );
        if response.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
        let response = response.on_hover_text(&hit.field.key_path);
        let activated = response.has_focus()
            && ui.input(|i| i.key_pressed(egui::Key::Enter) || i.key_pressed(egui::Key::Space));
        if response.clicked() || activated {
            *chosen = Some(hit.field.clone());
        }
    }
}

/// Entries matching every word of `query`. The palette exports [`INDEX`]; this helper is kept for
/// its name-and-words test (the Settings box uses [`settings_diff::search`]).
#[cfg(test)]
pub(super) fn search_hits(query: &str) -> Vec<(&'static str, Tab)> {
    let words: Vec<String> = query.split_whitespace().map(|w| w.to_lowercase()).collect();
    if words.is_empty() {
        return Vec::new();
    }
    INDEX
        .iter()
        .filter(|(name, tab, extra)| {
            let hay = format!("{} {} {}", name, tab_name(*tab), extra).to_lowercase();
            words.iter().all(|w| hay.contains(w.as_str()))
        })
        .map(|(n, t, _)| (*n, *t))
        .collect()
}

#[cfg(test)]
mod search_tests {
    use super::*;

    #[test]
    fn search_finds_settings_by_name_or_by_what_people_type() {
        let names = |q: &str| {
            search_hits(q)
                .into_iter()
                .map(|(n, _)| n)
                .collect::<Vec<_>>()
        };
        assert!(names("key").contains(&"Stream key"));
        assert!(names("fps").contains(&"Frame rate"));
        assert!(names("tiktok").contains(&"Vertical canvas"));
        // Every word has to match.
        assert_eq!(names("stream key"), vec!["Stream key"]);
        assert!(names("zzzz").is_empty() && names("   ").is_empty());
        // The tab name counts too.
    }

    #[test]
    fn every_index_entry_points_at_a_real_tab() {
        for (name, tab, _) in INDEX {
            assert!(!tab_name(*tab).is_empty(), "{name}");
        }
    }
}
