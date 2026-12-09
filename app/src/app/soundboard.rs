// Moved verbatim from app/mod.rs (APP-SPLIT-PLAN-2, commit 4).
use super::*;

/// A fresh, unique Soundboard pad id. Not shown to the user.
pub(super) fn new_pad_id() -> String {
    format!(
        "pad-{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or_default()
    )
}

pub(super) fn hex_to_color(s: &str) -> Option<Color32> {
    let s = s.trim().trim_start_matches('#');
    if s.len() != 6 {
        return None;
    }
    let byte = |i: usize| {
        s.get(i..i + 2)
            .and_then(|pair| u8::from_str_radix(pair, 16).ok())
    };
    Some(Color32::from_rgb(byte(0)?, byte(2)?, byte(4)?))
}

pub(super) fn color_to_hex(rgb: [u8; 3]) -> String {
    format!("#{:02x}{:02x}{:02x}", rgb[0], rgb[1], rgb[2])
}

impl FerrousApp {
    /// A grid of sound pads: click (or hold, for "While held" pads) to play, right-click to edit or
    /// remove. Laid out like the other docks: the list scrolls, a toolbar sits at the bottom, and
    /// the selected pad's settings open inline underneath the grid.
    pub(super) fn soundboard_dock(&mut self, ui: &mut egui::Ui) {
        crate::starter_sounds::seed_once(&mut self.settings.soundboard);
        let playing: std::collections::HashSet<String> =
            self.engine.soundboard().playing().into_iter().collect();
        let mut play_now: Vec<usize> = Vec::new();
        let mut release_now: Vec<String> = Vec::new();
        let mut remove_pad: Option<usize> = None;
        let mut add_pad = false;
        theme::card().show(ui, |ui| {
            ui.set_width(ui.available_width());
            widgets::dock_title(ui, "Soundboard");
            ui.set_min_height(ui.available_height());
            let list_h = (ui.available_height() - widgets::TOOLBAR_HEIGHT).max(30.0);
            egui::ScrollArea::vertical()
                .id_salt("soundboard_list")
                .max_height(list_h)
                .min_scrolled_height(list_h)
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    let gap = 6.0;
                    let avail = ui.available_width();
                    let cols = ((avail + gap) / (96.0 + gap)).floor().max(1.0) as usize;
                    let w = ((avail - gap * (cols as f32 - 1.0)) / cols as f32).floor();
                    let h = (w * 0.62).clamp(44.0, 64.0);
                    ui.spacing_mut().item_spacing = Vec2::new(gap, gap);
                    let n = self.settings.soundboard.pads.len();
                    if n == 0 {
                        ui.label(
                            RichText::new("No sounds yet. Use + below to add one.")
                                .small()
                                .color(theme::muted()),
                        );
                    }
                    for row_start in (0..n).step_by(cols) {
                        ui.horizontal(|ui| {
                            for i in row_start..(row_start + cols).min(n) {
                                let pad = &self.settings.soundboard.pads[i];
                                let is_playing = playing.contains(&pad.id);
                                let selected = self.pad_editor.as_deref() == Some(pad.id.as_str());
                                let base = hex_to_color(&pad.color)
                                    .map(|c| c.linear_multiply(0.55))
                                    .unwrap_or_else(theme::surface);
                                let (rect, resp) =
                                    ui.allocate_exact_size(Vec2::new(w, h), egui::Sense::click());
                                let bg = if is_playing {
                                    base.lerp_to_gamma(Color32::WHITE, 0.25)
                                } else if resp.hovered() {
                                    base.lerp_to_gamma(Color32::WHITE, 0.10)
                                } else {
                                    base
                                };
                                let p = ui.painter_at(rect);
                                p.rect_filled(rect, 6.0, bg);
                                let stroke = if is_playing {
                                    Stroke::new(2.0, theme::ok())
                                } else if selected {
                                    Stroke::new(1.5, theme::text())
                                } else {
                                    Stroke::new(1.0, theme::border())
                                };
                                p.rect_stroke(rect, 6.0, stroke, egui::StrokeKind::Inside);
                                let sub = if pad.file.trim().is_empty() {
                                    Some("no sound set")
                                } else if !pad.hotkey.trim().is_empty() {
                                    Some(pad.hotkey.as_str())
                                } else {
                                    None
                                };
                                let name_pos = if sub.is_some() {
                                    rect.center() - Vec2::new(0.0, 7.0)
                                } else {
                                    rect.center()
                                };
                                p.text(
                                    name_pos,
                                    Align2::CENTER_CENTER,
                                    &pad.name,
                                    egui::FontId::proportional(12.5),
                                    theme::text(),
                                );
                                if let Some(sub) = sub {
                                    p.text(
                                        rect.center() + Vec2::new(0.0, 10.0),
                                        Align2::CENTER_CENTER,
                                        sub,
                                        egui::FontId::proportional(9.5),
                                        theme::muted(),
                                    );
                                }
                                let holding_now = resp.is_pointer_button_down_on();
                                if pad.mode == ferrous_core::PlayMode::Hold {
                                    if holding_now {
                                        play_now.push(i);
                                    } else if self.pads_holding.contains(&pad.id) {
                                        release_now.push(pad.id.clone());
                                    }
                                } else if resp.clicked() {
                                    play_now.push(i);
                                }
                                if holding_now {
                                    self.pads_holding.insert(pad.id.clone());
                                } else {
                                    self.pads_holding.remove(&pad.id);
                                }
                                resp.context_menu(|ui| {
                                    if ui.button("✏  Edit").clicked() {
                                        self.pad_editor = Some(pad.id.clone());
                                        ui.close();
                                    }
                                    if ui.button("🗑  Remove").clicked() {
                                        remove_pad = Some(i);
                                        ui.close();
                                    }
                                });
                            }
                        });
                    }
                    ui.add_space(6.0);
                    self.pad_editor_inline(ui);
                });
            widgets::toolbar(ui, 3, |ui, tb| {
                if tb
                    .button(ui, "+", "Add a sound from a file", true)
                    .clicked()
                {
                    add_pad = true;
                }
                let sel = self.pad_editor.clone();
                if tb
                    .button(ui, "−", "Remove the selected pad", sel.is_some())
                    .clicked()
                {
                    if let Some(id) = sel {
                        remove_pad = self
                            .settings
                            .soundboard
                            .pads
                            .iter()
                            .position(|p| p.id == id);
                    }
                }
                if tb.button(ui, "■", "Stop all sounds", true).clicked() {
                    self.engine.soundboard().stop_all();
                }
            });
        });
        for i in play_now {
            if let Some(pad) = self.settings.soundboard.pads.get(i) {
                self.engine.soundboard().play(pad);
            }
        }
        for id in release_now {
            self.engine.soundboard().release(&id);
        }
        if let Some(i) = remove_pad {
            let id = self.settings.soundboard.pads.remove(i).id;
            if self.pad_editor.as_deref() == Some(id.as_str()) {
                self.pad_editor = None;
            }
        }
        if add_pad {
            if let Some(path) = rfd::FileDialog::new()
                .add_filter("Sound", &["wav", "mp3", "m4a", "aac", "flac", "wma", "ogg"])
                .pick_file()
            {
                let id = new_pad_id();
                let name = path
                    .file_stem()
                    .map(|s| s.to_string_lossy().into_owned())
                    .unwrap_or_else(|| "New sound".into());
                self.settings.soundboard.pads.push(ferrous_core::SoundPad {
                    id: id.clone(),
                    name,
                    file: path.display().to_string(),
                    ..Default::default()
                });
                self.pad_editor = Some(id);
            }
        }
    }

    /// The selected pad's settings, shown inline under the grid (not in a floating window).
    pub(super) fn pad_editor_inline(&mut self, ui: &mut egui::Ui) {
        let Some(id) = self.pad_editor.clone() else {
            return;
        };
        let Some(idx) = self
            .settings
            .soundboard
            .pads
            .iter()
            .position(|p| p.id == id)
        else {
            self.pad_editor = None;
            return;
        };
        let mut browse = false;
        let mut close = false;
        let mut preview = false;
        ui.separator();
        ui.horizontal(|ui| {
            widgets::section_title(ui, "Edit pad");
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui.small_button("✖").on_hover_text("Close").clicked() {
                    close = true;
                }
                if ui
                    .small_button("▶")
                    .on_hover_text("Preview this sound")
                    .clicked()
                {
                    preview = true;
                }
            });
        });
        egui::Grid::new(("pad_editor_grid", &id))
            .num_columns(2)
            .spacing([8.0, 6.0])
            .show(ui, |ui| {
                let pad = &mut self.settings.soundboard.pads[idx];
                widgets::row_label(ui, "Name");
                ui.add(egui::TextEdit::singleline(&mut pad.name).desired_width(f32::INFINITY));
                ui.end_row();
                widgets::row_label(ui, "File");
                ui.horizontal(|ui| {
                    let short = std::path::Path::new(&pad.file)
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_else(|| "(none)".into());
                    if ui.small_button("Browse…").clicked() {
                        browse = true;
                    }
                    ui.add(
                        egui::Label::new(RichText::new(short).small().color(theme::muted()))
                            .truncate(),
                    );
                });
                ui.end_row();
                widgets::row_label(ui, "Hotkey");
                ui.horizontal(|ui| {
                    let valid =
                        pad.hotkey.trim().is_empty() || crate::hotkeys::parse(&pad.hotkey).is_ok();
                    ui.add(
                        egui::TextEdit::singleline(&mut pad.hotkey)
                            .desired_width(110.0)
                            .hint_text("Ctrl+Shift+1"),
                    );
                    ui.label(if valid {
                        RichText::new("✔").color(theme::ok())
                    } else {
                        RichText::new("✖").color(theme::live())
                    });
                });
                ui.end_row();
                widgets::row_label(ui, "Plays");
                egui::ComboBox::from_id_salt("pad_mode")
                    .selected_text(match pad.mode {
                        ferrous_core::PlayMode::OneShot => "One-shot",
                        ferrous_core::PlayMode::Loop => "Loop",
                        ferrous_core::PlayMode::Hold => "While held",
                    })
                    .show_ui(ui, |ui| {
                        ui.selectable_value(
                            &mut pad.mode,
                            ferrous_core::PlayMode::OneShot,
                            "One-shot",
                        );
                        ui.selectable_value(&mut pad.mode, ferrous_core::PlayMode::Loop, "Loop");
                        ui.selectable_value(
                            &mut pad.mode,
                            ferrous_core::PlayMode::Hold,
                            "While held",
                        );
                    });
                ui.end_row();
                if pad.mode != ferrous_core::PlayMode::Hold {
                    widgets::row_label(ui, "Pressed again");
                    egui::ComboBox::from_id_salt("pad_retrigger")
                        .selected_text(match pad.retrigger {
                            ferrous_core::Retrigger::Restart => "Restarts it",
                            ferrous_core::Retrigger::Overlap => "Plays another copy",
                            ferrous_core::Retrigger::StopIfPlaying => "Stops it",
                        })
                        .show_ui(ui, |ui| {
                            ui.selectable_value(
                                &mut pad.retrigger,
                                ferrous_core::Retrigger::Restart,
                                "Restarts it",
                            );
                            ui.selectable_value(
                                &mut pad.retrigger,
                                ferrous_core::Retrigger::Overlap,
                                "Plays another copy",
                            );
                            ui.selectable_value(
                                &mut pad.retrigger,
                                ferrous_core::Retrigger::StopIfPlaying,
                                "Stops it",
                            );
                        });
                    ui.end_row();
                }
                widgets::row_label(ui, "Volume");
                ui.add(
                    egui::Slider::new(&mut pad.volume, 0.0..=2.0)
                        .custom_formatter(|v, _| crate::mixer::fmt_db(v as f32)),
                );
                ui.end_row();
                widgets::row_label(ui, "Color");
                ui.horizontal(|ui| {
                    let c = hex_to_color(&pad.color).unwrap_or(Color32::GRAY);
                    let mut rgb = [c.r(), c.g(), c.b()];
                    if ui.color_edit_button_srgb(&mut rgb).changed() {
                        pad.color = color_to_hex(rgb);
                    }
                    if ui.small_button("Default").clicked() {
                        pad.color.clear();
                    }
                });
                ui.end_row();
            });
        if preview {
            let pad = self.settings.soundboard.pads[idx].clone();
            self.engine.soundboard().play(&pad);
        }
        if browse {
            if let Some(path) = rfd::FileDialog::new()
                .add_filter("Sound", &["wav", "mp3", "m4a", "aac", "flac", "wma", "ogg"])
                .pick_file()
            {
                self.settings.soundboard.pads[idx].file = path.display().to_string();
            }
        }
        if close {
            self.pad_editor = None;
        }
    }
}
