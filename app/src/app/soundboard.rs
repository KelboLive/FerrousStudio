//! Soundboard: quick audio playback panel.
//!
//! This file implements the soundboard: quick audio playback, soundboard
//! controls, and audio triggers. Agents working on the soundboard should
//! read this first.
// Moved verbatim from app/mod.rs (APP-SPLIT-PLAN-2, commit 4).
use super::*;
use crate::icons::{self, Icon};
use crate::kit;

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

/// A pad's picture, from what it is called, and the colour it gets until it is given one.
fn pad_look(name: &str, i: usize) -> (Icon, Color32) {
    use theme::hue;
    const KNOWN: [(Icon, &[&str]); 9] = [
        (Icon::Megaphone, &["horn", "siren", "alarm", "alert"]),
        (Icon::Crown, &["win", "victory", "level", "gg", "champion"]),
        (Icon::Heart, &["love", "aww", "kiss", "heart"]),
        (
            Icon::Users,
            &["applause", "clap", "cheer", "crowd", "laugh"],
        ),
        (
            Icon::Lightning,
            &["boom", "bang", "hit", "zap", "thunder", "whoosh"],
        ),
        (
            Icon::Music,
            &["music", "intro", "outro", "song", "theme", "jingle"],
        ),
        (
            Icon::Waves,
            &["drum", "rim", "beat", "roll", "bass", "kick", "snare"],
        ),
        (
            Icon::Close,
            &["fail", "wrong", "buzz", "error", "sad", "lose"],
        ),
        (Icon::Alerts, &["bell", "ding", "chime", "notif", "pop"]),
    ];
    let low = name.to_lowercase();
    let icon = KNOWN
        .iter()
        .find(|(_, words)| words.iter().any(|w| low.contains(w)))
        .map_or(Icon::Speaker, |k| k.0);
    let hues = [
        hue::pink(),
        hue::amber(),
        hue::violet(),
        hue::green(),
        hue::blue(),
        hue::cyan(),
        hue::teal(),
    ];
    (icon, hues[i % hues.len()])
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
            let list_h = (ui.available_height() - 48.0 - theme::SPACE_S).max(30.0);
            egui::ScrollArea::vertical()
                .id_salt("soundboard_list")
                .max_height(list_h)
                .min_scrolled_height(list_h)
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    let gap = 10.0;
                    let avail = ui.available_width();
                    let cols = ((avail + gap) / (118.0 + gap)).floor().max(1.0) as usize;
                    let w = ((avail - gap * (cols as f32 - 1.0)) / cols as f32).floor();
                    let h = (w * 0.8).clamp(84.0, 104.0);
                    ui.spacing_mut().item_spacing = Vec2::new(gap, gap);
                    let n = self.settings.soundboard.pads.len();
                    // One more place than there are pads: the last one adds a sound.
                    for row_start in (0..=n).step_by(cols) {
                        ui.horizontal(|ui| {
                            for i in row_start..(row_start + cols).min(n + 1) {
                                let sense = egui::Sense::click();
                                let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, h), sense);
                                let p = ui.painter_at(rect.expand(3.0));
                                let radius = theme::radius_card();
                                if i == n {
                                    add_pad |= add_tile(ui, &p, rect, &resp);
                                    continue;
                                }
                                let pad = &self.settings.soundboard.pads[i];
                                let is_playing = playing.contains(&pad.id);
                                let selected = self.pad_editor.as_deref() == Some(pad.id.as_str());
                                let (icon, own) = pad_look(&pad.name, i);
                                // A dark colour is lifted until its icon can be read.
                                let hue = hex_to_color(&pad.color).map_or(own, |c| {
                                    let light = c.r().max(c.g()).max(c.b());
                                    c.lerp_to_gamma(Color32::WHITE, (f32::from(235 - light.min(235)) / 160.0).clamp(0.12, 0.6))
                                });
                                let down = resp.is_pointer_button_down_on();
                                let fill = theme::card_fill().lerp_to_gamma(
                                    Color32::WHITE,
                                    match (is_playing || down, resp.hovered()) {
                                        (true, _) => 0.11,
                                        (_, true) => 0.05,
                                        _ => 0.0,
                                    },
                                );
                                p.rect_filled(rect, radius, fill);
                                theme::raise(&p, rect, radius);
                                let ring = if is_playing {
                                    Some(Stroke::new(2.0, hue))
                                } else if selected {
                                    Some(Stroke::new(2.0, theme::accent()))
                                } else if resp.has_focus() {
                                    Some(theme::focus_ring())
                                } else {
                                    None
                                };
                                if let Some(ring) = ring {
                                    p.rect_stroke(rect, radius, ring, egui::StrokeKind::Inside);
                                }
                                let tile = Rect::from_min_size(rect.min + Vec2::splat(12.0), Vec2::splat(32.0));
                                icons::tile(&p, tile, icon, hue);
                                let missing = pad.file.trim().is_empty();
                                let key = pad.hotkey.trim();
                                let end = egui::pos2(rect.right() - 11.0, tile.center().y);
                                if is_playing {
                                    playing_bars(ui, &p, end - Vec2::new(9.0, 0.0), hue);
                                } else if !key.is_empty() {
                                    let room = end.x - tile.right() - 6.0;
                                    let g = p.layout_no_wrap(key.into(), theme::font_ui(theme::TYPE_MICRO), theme::muted());
                                    if g.size().x <= room {
                                        p.galley(end - Vec2::new(g.size().x, g.size().y / 2.0), g, theme::muted());
                                    }
                                }
                                let name = egui::pos2(rect.left() + 12.0, rect.bottom() - if missing { 29.0 } else { 19.0 });
                                kit::one_line(&p, name, &pad.name, theme::font_display(theme::TYPE_BODY), theme::text(), w - 22.0);
                                if missing {
                                    let at = egui::pos2(rect.left() + 12.0, rect.bottom() - 13.0);
                                    kit::one_line(&p, at, "No sound chosen", theme::font_ui(theme::TYPE_MICRO), theme::warn(), w - 22.0);
                                }
                                resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, is_playing, &pad.name));
                                if pad.mode == ferrous_core::PlayMode::Hold {
                                    if down {
                                        play_now.push(i);
                                    } else if self.pads_holding.contains(&pad.id) {
                                        release_now.push(pad.id.clone());
                                    }
                                } else if resp.clicked() {
                                    play_now.push(i);
                                }
                                if down {
                                    self.pads_holding.insert(pad.id.clone());
                                } else {
                                    self.pads_holding.remove(&pad.id);
                                }
                                resp.on_hover_cursor(egui::CursorIcon::PointingHand).context_menu(|ui| {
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
                    if n == 0 {
                        kit::note(ui, "Add a sound, then click it to play it on your stream. Right-click a sound to give it a shortcut or a color.");
                    }
                    ui.add_space(theme::row_gap());
                    self.pad_editor_inline(ui);
                });
            // How loud the whole board is, and the button to reach for when it is too much.
            let (bar, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 48.0), egui::Sense::hover());
            ui.painter().rect_filled(bar, theme::radius_card(), theme::card_fill());
            theme::raise(ui.painter(), bar, theme::radius_card());
            let mut inner = ui.new_child(
                egui::UiBuilder::new()
                    .max_rect(bar.shrink2(Vec2::new(12.0, 0.0)))
                    .layout(Layout::right_to_left(Align::Center)),
            );
            let words = if bar.width() > 330.0 { "Stop all sounds" } else { "Stop" };
            if kit::button(&mut inner, Some(Icon::Square), words).on_hover_text("Stops every sound that is playing").clicked() {
                self.engine.soundboard().stop_all();
            }
            if let Some(ch) = self.engine.mixer().channel("soundboard") {
                let left = Rect::from_min_max(
                    bar.left_top() + Vec2::new(14.0, 0.0),
                    egui::pos2(inner.min_rect().left() - 12.0, bar.bottom()),
                );
                board_volume(ui, left, &ch);
            }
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
        kit::card(ui, |ui| {
            ui.spacing_mut().item_spacing = Vec2::new(8.0, 7.0);
            ui.horizontal(|ui| {
                ui.label(RichText::new("Edit sound").font(theme::font_display(theme::TYPE_TITLE)));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    close = kit::icon_button(ui, Icon::Close, "Close").clicked();
                    preview = kit::icon_button(ui, Icon::Play, "Play this sound").clicked();
                });
            });
            let pad = &mut self.settings.soundboard.pads[idx];
            kit::label(ui, "Name", "");
            kit::field(ui, egui::TextEdit::singleline(&mut pad.name));
            let file = std::path::Path::new(&pad.file)
                .file_name()
                .map_or("Nothing chosen".into(), |n| {
                    n.to_string_lossy().into_owned()
                });
            kit::label(ui, "Sound file", &file);
            browse = kit::button(ui, Some(Icon::Folder), "Browse").clicked();
            kit::label(ui, "Shortcut", "");
            kit::field(
                ui,
                egui::TextEdit::singleline(&mut pad.hotkey).hint_text("Ctrl+Shift+1"),
            );
            if !pad.hotkey.trim().is_empty() && crate::hotkeys::parse(&pad.hotkey).is_err() {
                kit::trouble(
                    ui,
                    "That isn't a shortcut Windows knows. Try something like Ctrl+Shift+1.",
                );
            }
            use ferrous_core::{PlayMode, Retrigger};
            kit::label(ui, "Plays", "");
            let modes = [
                (PlayMode::OneShot, "Once"),
                (PlayMode::Loop, "Over and over"),
                (PlayMode::Hold, "While held"),
            ];
            let shown = modes.iter().find(|m| m.0 == pad.mode).map_or("", |m| m.1);
            kit::dropdown(ui, "pad_mode", shown, |ui| {
                for (m, text) in modes {
                    ui.selectable_value(&mut pad.mode, m, text);
                }
            });
            if pad.mode != PlayMode::Hold {
                kit::label(ui, "Pressed again", "");
                let again = [
                    (Retrigger::Restart, "Starts over"),
                    (Retrigger::Overlap, "Plays another copy"),
                    (Retrigger::StopIfPlaying, "Stops it"),
                ];
                let shown = again
                    .iter()
                    .find(|m| m.0 == pad.retrigger)
                    .map_or("", |m| m.1);
                kit::dropdown(ui, "pad_retrigger", shown, |ui| {
                    for (m, text) in again {
                        ui.selectable_value(&mut pad.retrigger, m, text);
                    }
                });
            }
            ui.add_space(2.0);
            kit::slider(
                ui,
                "Volume",
                &mut pad.volume,
                0.0..=2.0,
                kit::Unit::PERCENT,
                Some(1.0),
            );
            ui.horizontal(|ui| {
                widgets::row_label(ui, "Color");
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let c = hex_to_color(&pad.color).unwrap_or(pad_look(&pad.name, idx).1);
                    let mut rgb = [c.r(), c.g(), c.b()];
                    if ui.color_edit_button_srgb(&mut rgb).changed() {
                        pad.color = color_to_hex(rgb);
                    }
                    if !pad.color.is_empty() && ui.button("Default").clicked() {
                        pad.color.clear();
                    }
                });
            });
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

/// The empty place at the end of the grid. True when it was clicked.
fn add_tile(ui: &egui::Ui, p: &egui::Painter, rect: Rect, resp: &egui::Response) -> bool {
    kit::dashed(p, rect, resp.hovered() || resp.has_focus());
    let at = rect.center() - Vec2::new(0.0, 12.0);
    icons::paint(
        p,
        Rect::from_center_size(at, Vec2::splat(20.0)),
        Icon::Plus,
        theme::accent(),
    );
    let font = theme::font_ui(theme::TYPE_BODY);
    p.text(
        rect.center() + Vec2::new(0.0, 14.0),
        Align2::CENTER_CENTER,
        "Add sound",
        font,
        theme::text(),
    );
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, "Add sound"));
    if resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    resp.clicked()
}

/// Four little bars that move while a pad plays.
fn playing_bars(ui: &egui::Ui, p: &egui::Painter, at: Pos2, ink: Color32) {
    let t = if theme::calm() {
        0.0
    } else {
        ui.input(|i| i.time) as f32
    };
    for i in 0..4 {
        let i = i as f32;
        let h = 6.0 + 9.0 * (0.5 + 0.5 * (t * (5.0 + i * 1.3) + i * 1.7).sin());
        let x = at.x + (i - 1.5) * 5.0;
        p.rect_filled(
            Rect::from_center_size(egui::pos2(x, at.y), Vec2::new(3.0, h)),
            1.5,
            ink,
        );
    }
    ui.ctx()
        .request_repaint_after(std::time::Duration::from_millis(33));
}

/// The Soundboard channel's fader, as in the mixer, lying down.
fn board_volume(ui: &mut egui::Ui, rect: Rect, ch: &ferrous_audio::AudioChannel) {
    let icon = Rect::from_center_size(
        egui::pos2(rect.left() + 9.0, rect.center().y),
        Vec2::splat(18.0),
    );
    icons::paint(ui.painter(), icon, Icon::Speaker, theme::muted());
    let now = ch.volume();
    let font = theme::font_ui(theme::TYPE_BODY);
    let wide = rect.width() > 170.0;
    let end = if wide {
        rect.right() - 58.0
    } else {
        rect.right()
    };
    let track = Rect::from_min_max(
        egui::pos2(rect.left() + 30.0, rect.center().y - 9.0),
        egui::pos2(end, rect.center().y + 9.0),
    );
    if track.width() < 24.0 {
        return;
    }
    if wide {
        let at = egui::pos2(rect.right(), rect.center().y);
        ui.painter().text(
            at,
            Align2::RIGHT_CENTER,
            crate::mixer::fmt_db(now),
            font,
            theme::text(),
        );
    }
    let resp = ui.interact(
        track,
        ui.id().with("board_volume"),
        egui::Sense::click_and_drag(),
    );
    let (a, b) = (track.left() + 7.0, track.right() - 7.0);
    // Even steps for the ear: the middle of the track is about half as loud.
    if let Some(p) = resp
        .interact_pointer_pos()
        .filter(|_| resp.is_pointer_button_down_on())
    {
        ch.set_volume(((p.x - a) / (b - a)).clamp(0.0, 1.0).powi(3));
    }
    if resp.double_clicked() {
        ch.set_volume(1.0);
    }
    let now = ch.volume();
    let x = egui::lerp(a..=b, now.clamp(0.0, 1.0).cbrt());
    let p = ui.painter();
    let line = Rect::from_center_size(track.center(), Vec2::new(track.width(), 5.0));
    p.rect_filled(line, 2.5, theme::well());
    p.rect_filled(line.with_max_x(x), 2.5, theme::accent());
    let grip = Rect::from_center_size(egui::pos2(x, track.center().y), Vec2::new(13.0, 16.0));
    p.rect_filled(
        grip,
        4.5,
        Color32::from_gray(if resp.hovered() { 255 } else { 228 }),
    );
    resp.widget_info(|| egui::WidgetInfo::slider(true, f64::from(now), "Soundboard volume"));
    resp.on_hover_text("How loud the whole Soundboard is. Double-click for full volume.");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pad_gets_a_picture_from_its_name() {
        assert_eq!(pad_look("Air Horn", 0).0, Icon::Megaphone);
        assert_eq!(pad_look("Drum roll", 0).0, Icon::Waves);
        assert_eq!(pad_look("Something else", 0).0, Icon::Speaker);
        assert_ne!(pad_look("a", 0).1, pad_look("a", 1).1);
    }
}
