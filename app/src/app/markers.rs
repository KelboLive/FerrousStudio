//! Recording markers: the Markers panel, and the button in Controls.
//!
//! A marker is a moment of the recording with a name. They can be named and taken out while it runs;
//! when it stops they are written beside the file as YouTube chapters. The panel keeps the last
//! recording's list after that, so it can still be copied.

use super::*;
use crate::kit;

/// A marker's place in the recording, as it is written everywhere.
fn clock(at: Duration) -> String {
    let s = at.as_secs();
    format!("{:02}:{:02}:{:02}", s / 3600, (s / 60) % 60, s % 60)
}

/// What was done to one row of the list.
enum Edit {
    Name(usize, String),
    Remove(usize),
}

/// One marker: when, what, and the way out.
fn row(ui: &mut egui::Ui, i: usize, (at, name): &(Duration, String), live: bool) -> Option<Edit> {
    let mut edit = None;
    ui.push_id(i, |ui| {
        ui.allocate_ui_with_layout(
            Vec2::new(ui.available_width(), kit::FIELD_H),
            Layout::left_to_right(Align::Center),
            |ui| {
                ui.spacing_mut().item_spacing.x = theme::SPACE_S;
                ui.label(
                    RichText::new(clock(*at))
                        .font(theme::font_display(theme::TYPE_BODY))
                        .color(theme::hue::amber()),
                );
                if !live {
                    ui.add(egui::Label::new(name).truncate());
                    return;
                }
                let mut text = name.clone();
                let room = ui.available_width() - kit::FIELD_H - theme::SPACE_S;
                ui.allocate_ui(Vec2::new(room, kit::FIELD_H), |ui| {
                    let field = egui::TextEdit::singleline(&mut text).hint_text("Name it");
                    let r = kit::field(ui, field)
                        .accessible_name(format!("Name of the marker at {}", clock(*at)));
                    if r.changed() {
                        edit = Some(Edit::Name(i, text.clone()));
                    }
                });
                if kit::icon_button(ui, Icon::Close, "Remove this marker").clicked() {
                    edit = Some(Edit::Remove(i));
                }
            },
        );
    });
    edit
}

impl FerrousApp {
    /// The keys that do `action`, for a button that shows them. Empty when there are none.
    pub(super) fn keys_of(&self, action: &HotkeyAction) -> String {
        self.settings
            .hotkeys
            .iter()
            .find(|h| h.action == *action && !h.keys.trim().is_empty())
            .map(|h| h.keys.clone())
            .unwrap_or_default()
    }

    /// Add Marker, under Stop Recording.
    pub(super) fn marker_button(&mut self, ui: &mut egui::Ui, row_h: f32) {
        let recording = self.engine.is_recording();
        let keys = if recording {
            self.keys_of(&HotkeyAction::AddMarker)
        } else {
            String::new()
        };
        let hit = secondary_action_with(
            ui,
            Lead::Icon(Icon::Star, theme::hue::amber()),
            "Add Marker",
            &keys,
            false,
            recording,
            Vec2::new(ui.available_width(), row_h),
        )
        .on_hover_text(if recording {
            "Remembers this moment. Name it in the Markers panel (Docks menu)."
        } else {
            "Start recording first. A marker remembers a moment of it."
        })
        .clicked();
        if hit {
            self.perform(HotkeyAction::AddMarker);
        }
    }

    pub(super) fn markers_dock(&mut self, ui: &mut egui::Ui) {
        let live = self.engine.is_recording();
        if live {
            self.markers = self.engine.record_markers();
        }
        let mut edit = None;
        let mut add = false;
        theme::card().show(ui, |ui| {
            ui.set_width(ui.available_width());
            widgets::dock_title(ui, "Markers");
            ui.set_min_height(ui.available_height());
            if self.markers.is_empty() {
                let (text, act) = if live {
                    (
                        "Mark the good moments while you record. You get them as chapters for YouTube.",
                        Some("Add Marker"),
                    )
                } else {
                    (
                        "Start recording, then mark the good moments. You get them as chapters for YouTube.",
                        None,
                    )
                };
                add = kit::empty(ui, Icon::Star, theme::hue::amber(), "No markers yet", text, act);
                return;
            }
            let buttons = if live { 2.0 } else { 1.0 };
            let foot = (theme::CTA_HEIGHT + theme::SPACE_S) * buttons + 26.0;
            let list_h = (ui.available_height() - foot).max(30.0);
            egui::ScrollArea::vertical()
                .id_salt("markers_list")
                .max_height(list_h)
                .min_scrolled_height(list_h)
                .auto_shrink([false, false])
                .stick_to_bottom(true)
                .show(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = theme::SPACE_XS;
                    for (i, m) in self.markers.iter().enumerate() {
                        if let Some(e) = row(ui, i, m, live) {
                            edit = Some(e);
                        }
                    }
                });
            kit::note(
                ui,
                if live {
                    "Saved next to the recording when you stop."
                } else {
                    "From your last recording."
                },
            );
            if live {
                add = kit::secondary(ui, Some(Icon::Star), "Add Marker").clicked();
            }
            self.copy_chapters(ui);
        });
        if add {
            self.perform(HotkeyAction::AddMarker);
        }
        match edit {
            Some(Edit::Name(i, name)) => self.engine.rename_record_marker(i, &name),
            Some(Edit::Remove(i)) => self.engine.remove_record_marker(i),
            None => {}
        }
    }

    fn copy_chapters(&self, ui: &mut egui::Ui) {
        let r = kit::secondary(ui, Some(Icon::Copy), "Copy for YouTube").on_hover_text(
            "Paste it into your video's description: YouTube turns it into chapters.",
        );
        if r.clicked() {
            ui.ctx()
                .copy_text(ferrous_engine::chapter_list(&self.markers));
        }
    }
}
