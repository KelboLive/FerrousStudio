use super::*;

impl FerrousApp {
    pub(super) fn scenes_dock(&mut self, ui: &mut egui::Ui) {
        theme::card().show(ui, |ui| {
            ui.set_width(ui.available_width());
            widgets::dock_title(ui, "Scenes");
            let mut switch_to = None;
            for i in 0..self.scenes.scenes.len() {
                if let Some(Rename::Scene(idx, buf)) = &mut self.rename {
                    if *idx == i {
                        let r = ui.text_edit_singleline(buf);
                        // Ask for focus once, when the box appears. Asking
                        // every frame hands focus straight back after Enter,
                        // so the box never reports that editing finished.
                        if !r.has_focus() && !r.lost_focus() {
                            r.request_focus();
                        }
                        if r.lost_focus() {
                            let cancelled = ui.input(|i| i.key_pressed(egui::Key::Escape));
                            let name = buf.trim().to_string();
                            if !name.is_empty() && !cancelled {
                                self.scenes.scenes[i].name = name;
                            }
                            self.rename = None;
                        }
                        continue;
                    }
                }
                let current = self.edit_index() == i;
                let live = self.studio_mode && self.scenes.current == i;
                let mut label = if live { format!("● {}", self.scenes.scenes[i].name) } else { self.scenes.scenes[i].name.clone() };
                if self.scenes.scenes[i].transition.is_some() {
                    label.push_str("  ⇄");
                }
                let r = ui.add_sized([ui.available_width(), 26.0], egui::Button::selectable(current, label));
                let count = self.scenes.scenes.len();
                r.context_menu(|ui| {
                    ui.set_min_width(210.0);
                    if ui.button("✏  Rename").clicked() {
                        self.rename = Some(Rename::Scene(i, self.scenes.scenes[i].name.clone()));
                        ui.close();
                    }
                    if ui
                        .button("⧉  Duplicate")
                        .on_hover_text(
                            "Copies the scene. Screens, cameras and other live sources become clones of the originals, so nothing is captured twice.",
                        )
                        .clicked()
                    {
                        if let Some(at) = self.scenes.duplicate_scene(i) {
                            self.history_note_scene_added(at);
                        }
                        ui.close();
                    }
                    ui.separator();
                    if ui.add_enabled(i > 0, egui::Button::new("▲  Move up")).clicked() {
                        self.scenes.move_scene(i, -1);
                        ui.close();
                    }
                    if ui.add_enabled(i + 1 < count, egui::Button::new("▼  Move down")).clicked() {
                        self.scenes.move_scene(i, 1);
                        ui.close();
                    }
                    ui.separator();
                    ui.menu_button("⇄  Transition", |ui| {
                        ui.set_min_width(250.0);
                        let mut own = self.scenes.scenes[i].transition.is_some();
                        if ui.checkbox(&mut own, "Use a different transition for this scene").on_hover_text("Used whenever this scene goes live.").changed() {
                            self.scenes.scenes[i].transition = own.then(|| self.scenes.transition.clone());
                        }
                        if let Some(t) = &mut self.scenes.scenes[i].transition {
                            transition_editor(ui, "scene_tkind", t);
                        } else {
                            ui.label(RichText::new("Following the main transition.").small().color(theme::muted()));
                        }
                    });
                    ui.separator();
                    if ui
                        .add_enabled(count > 1, egui::Button::new(RichText::new("🗑  Delete").color(theme::live())))
                        .on_hover_text("Ctrl+Z brings it back.")
                        .clicked()
                    {
                        let name = self.scenes.scenes[i].name.clone();
                        self.scenes.remove_scene(i);
                        self.studio_scene = self.studio_scene.min(self.scenes.scenes.len() - 1);
                        self.toast_undo(format!("Deleted scene “{name}”"));
                        ui.close();
                    }
                });
                if r.clicked() {
                    switch_to = Some(i);
                }
                if r.double_clicked() {
                    self.rename = Some(Rename::Scene(i, self.scenes.scenes[i].name.clone()));
                }
            }
            if let Some(i) = switch_to {
                if self.studio_mode {
                    self.studio_scene = i;
                } else {
                    self.scenes.current = i;
                }
                self.selected = None;
            }
            ui.horizontal_wrapped(|ui| {
                let mut template = None;
                ui.menu_button("+ Scene", |ui| {
                    ui.set_min_width(260.0);
                    if ui.button("Empty scene").clicked() {
                        template = Some(Template::Blank);
                        ui.close();
                    }
                    ui.separator();
                    ui.label(RichText::new("Start from a template").small().color(theme::muted()));
                    for t in Template::ALL {
                        if ui.button(t.name()).on_hover_text(t.blurb()).clicked() {
                            template = Some(t);
                            ui.close();
                        }
                    }
                });
                if let Some(t) = template {
                    self.add_scene_from_template(t);
                }
                let can_remove = self.scenes.scenes.len() > 1;
                if ui.add_enabled(can_remove, egui::Button::new("Remove")).on_hover_text("Remove the selected scene").clicked() {
                    let i = self.edit_index();
                    let name = self.scenes.scenes[i].name.clone();
                    self.scenes.remove_scene(i);
                    self.studio_scene = self.studio_scene.min(self.scenes.scenes.len() - 1);
                    self.toast_undo(format!("Deleted scene “{name}”"));
                }
                if ui.button("Rename").on_hover_text("Rename (or double-click a scene)").clicked() {
                    let i = self.edit_index();
                    self.rename = Some(Rename::Scene(i, self.scenes.scenes[i].name.clone()));
                }
            });
        });
    }

    /// Makes a freshly added scene the one being edited.
    pub(super) fn history_note_scene_added(&mut self, at: usize) {
        if self.studio_mode {
            self.studio_scene = at;
        } else {
            self.scenes.current = at;
        }
        self.selected = None;
    }

    pub(super) fn sources_dock(&mut self, ui: &mut egui::Ui) {
        theme::card().show(ui, |ui| {
            ui.set_width(ui.available_width());
            widgets::dock_title(ui, "Sources");
            let ids: Vec<u64> = self.edit_scene().items.iter().rev().map(|i| i.id).collect();
            if ids.is_empty() {
                self.empty_sources(ui);
            }
            for (row_idx, id) in ids.iter().copied().enumerate() {
                let errored = self.engine.source_info(id).and_then(|(_, e)| e).is_some();
                let selected = self.selected == Some(id);
                let mut rename_done = None;
                let mut toggle_vertical = None;
                let mut open_props = false;
                let mut menu_action = None;
                let vertical_on = self.vertical_size().is_some();
                let vertical_vis: Vec<(u64, bool)> = self.edit_scene().vertical.iter().map(|p| (p.item_id, p.visible)).collect();
                let cur = self.edit_index();
                let rename = &mut self.rename;
                let selected_slot = &mut self.selected;
                let Some(item) = self.scenes.scenes[cur].items.iter_mut().find(|i| i.id == id) else { continue };
                // OBS-style row: name on the left, fixed-size eye and lock
                // toggles on the right (so they line up in every row whatever
                // their state), right-click for the source menu.
                let row = ui.allocate_space(Vec2::new(ui.available_width(), 26.0)).1;
                let resp = ui.interact(row, egui::Id::new(("source_row", id)), Sense::click());
                let (row_name, row_visible) = (item.name.clone(), item.visible);
                resp.widget_info(|| {
                    let mut info = egui::WidgetInfo::selected(egui::Role::Button, true, selected, &row_name);
                    if !row_visible {
                        info.label = Some(format!("{row_name} (hidden)"));
                    }
                    info
                });
                let fill = if selected {
                    Some(theme::accent().linear_multiply(0.35))
                } else if resp.hovered() {
                    Some(theme::surface())
                } else {
                    None
                };
                if let Some(f) = fill {
                    ui.painter().rect_filled(row, 4.0, f);
                }
                if resp.has_focus() {
                    ui.painter().rect_stroke(row, 4.0, widgets::focus_stroke(), StrokeKind::Inside);
                }
                if resp.clicked() || resp.secondary_clicked() {
                    *selected_slot = Some(id);
                }
                if resp.double_clicked() {
                    open_props = true;
                }
                // The rows are painted by hand, so keyboard activation is handled here: Enter
                // selects and opens Properties, Space toggles visibility, and the arrows move
                // between sources.
                if resp.has_focus() {
                    if ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                        *selected_slot = Some(id);
                        open_props = true;
                    }
                    if ui.input(|i| i.key_pressed(egui::Key::Space)) {
                        *selected_slot = Some(id);
                        item.visible = !item.visible;
                    }
                    let target = if ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowUp)) {
                        row_idx.checked_sub(1)
                    } else if ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowDown)) {
                        (row_idx + 1 < ids.len()).then_some(row_idx + 1)
                    } else {
                        None
                    };
                    if let Some(t) = target {
                        *selected_slot = Some(ids[t]);
                        ui.memory_mut(|m| m.request_focus(egui::Id::new(("source_row", ids[t]))));
                    }
                }
                ui.scope_builder(egui::UiBuilder::new().max_rect(row.shrink2(Vec2::new(6.0, 0.0))).layout(Layout::right_to_left(Align::Center)), |ui| {
                    let icon = |ui: &mut egui::Ui, glyph: &str, on: bool, tip: &str| -> bool {
                        let text = RichText::new(glyph).color(if on { theme::text() } else { theme::muted().linear_multiply(0.6) });
                        ui.add_sized([24.0, 22.0], egui::Button::new(text).frame(false)).on_hover_text(tip).clicked()
                    };
                    // Only the eye is always shown: it is the source's state. The lock and the vertical
                    // toggle appear on the selected or hovered row, or when they are switched off, so a
                    // list of sources stays readable. The right-click menu also has Show/Hide and Lock.
                    let row_active = selected || resp.hovered();
                    if (row_active || item.locked) && icon(ui, if item.locked { "🔒" } else { "🔓" }, item.locked, "Lock position") {
                        item.locked = !item.locked;
                    }
                    if icon(ui, "👁", item.visible, "Show / hide") {
                        item.visible = !item.visible;
                    }
                    if vertical_on {
                        let vis = vertical_vis.iter().find(|(i, _)| *i == id).map(|(_, v)| *v).unwrap_or(item.visible);
                        if (row_active || !vis) && icon(ui, "📱", vis, "Show / hide on the vertical canvas") {
                            toggle_vertical = Some(id);
                        }
                    }
                    ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                        if let Some(Rename::Item(rid, buf)) = rename {
                            if *rid == id {
                                let r = ui.add(egui::TextEdit::singleline(buf).desired_width(ui.available_width()));
                                if !r.has_focus() && !r.lost_focus() {
                                    r.request_focus();
                                }
                                if r.lost_focus() {
                                    let cancelled = ui.input(|i| i.key_pressed(egui::Key::Escape));
                                    rename_done = Some(if cancelled { String::new() } else { buf.trim().to_string() });
                                }
                                return;
                            }
                        }
                        let mut text = RichText::new(&item.name);
                        if !item.visible {
                            text = text.color(theme::muted());
                        }
                        if errored {
                            text = text.color(theme::warn());
                        }
                        ui.add(egui::Label::new(text).truncate().selectable(false));
                    });
                });
                let (visible, locked, keep) = (item.visible, item.locked, item.keep_running);
                let vertical_now = vertical_on.then(|| vertical_vis.iter().find(|(i, _)| *i == id).map(|(_, v)| *v).unwrap_or(visible));
                resp.context_menu(|ui| menu_action = source_menu(ui, visible, locked, keep, vertical_now));
                if let Some(id) = toggle_vertical {
                    if let Some((w, h)) = self.vertical_size() {
                        let (mw, mh) = self.canvas_size();
                        if let Some(p) = self.edit_scene_mut().vertical_placement_mut(id, (w as u32, h as u32), (mw as u32, mh as u32)) {
                            p.visible = !p.visible;
                        }
                    }
                }
                if let Some(name) = rename_done {
                    if !name.is_empty() {
                        if let Some(item) = self.item_mut(id) {
                            item.name = name;
                        }
                    }
                    self.rename = None;
                }
                if open_props {
                    menu_action = Some(SourceAction::Properties);
                }
                if let Some(a) = menu_action {
                    self.source_action(id, a, false);
                }
            }
            // F2 renames the selected source, as in OBS.
            if let Some(id) = self.selected {
                if self.rename.is_none() && !ui.ctx().egui_wants_keyboard_input() && ui.input(|i| i.key_pressed(egui::Key::F2)) {
                    self.source_action(id, SourceAction::Rename, false);
                }
            }
            ui.horizontal_wrapped(|ui| {
                if ui.button("+ Source").on_hover_text("Add a source to this scene").clicked() {
                    self.add_source.open();
                }
                let sel = self.selected;
                if ui.add_enabled(sel.is_some(), egui::Button::new("Remove")).on_hover_text("Remove the selected source").clicked() {
                    if let Some(id) = sel {
                        self.source_action(id, SourceAction::Remove, false);
                    }
                }
                if ui.add_enabled(sel.is_some(), egui::Button::new("⬆")).on_hover_text("Move up").clicked() {
                    self.move_selected(1);
                }
                if ui.add_enabled(sel.is_some(), egui::Button::new("⬇")).on_hover_text("Move down").clicked() {
                    self.move_selected(-1);
                }
                ui.separator();
                if ui.add_enabled(self.history.can_undo(), egui::Button::new("↶")).on_hover_text("Undo (Ctrl+Z)").clicked() {
                    self.undo_edit();
                }
                if ui.add_enabled(self.history.can_redo(), egui::Button::new("↷")).on_hover_text("Redo (Ctrl+Shift+Z)").clicked() {
                    self.redo_edit();
                }
            });
        });
    }

    /// A new source of `kind` with sensible defaults. `None` if the user
    /// cancelled a file picker.
    pub(super) fn make_source(&mut self, kind: &crate::add_source::Kind) -> Option<(String, SourceConfig)> {
        use crate::add_source::Kind;
        let (cw, ch) = self.canvas_size();
        Some(match kind {
            Kind::Display => ("Display Capture".into(), SourceConfig::DisplayCapture { monitor_index: 0, capture_cursor: true }),
            Kind::Game => ("Game Capture".into(), SourceConfig::GameCapture { program: String::new(), capture_cursor: true }),
            Kind::Window => {
                self.windows = ferrous_capture::list_windows();
                let title = self.windows.first().map(|w| w.title.clone()).unwrap_or_default();
                ("Window Capture".into(), SourceConfig::WindowCapture { title_contains: title, capture_cursor: true })
            }
            Kind::Image => {
                let path = rfd::FileDialog::new().add_filter("Images", &["png", "jpg", "jpeg", "bmp", "gif", "webp"]).pick_file()?;
                (path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or("Image".into()), SourceConfig::Image { path })
            }
            Kind::Camera => {
                self.refresh_devices();
                let device = self.video_devices.first().cloned().unwrap_or_default();
                ("Video Capture Device".into(), SourceConfig::VideoDevice { device, resolution: None, fps: None, audio_device: None })
            }
            Kind::Media => {
                let path = rfd::FileDialog::new()
                    .add_filter("Media", &["mp4", "mkv", "mov", "webm", "avi", "flv", "ts", "mp3", "wav", "ogg", "flac", "gif"])
                    .pick_file()?;
                (
                    path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or("Media".into()),
                    SourceConfig::Media { input: path.display().to_string(), looping: true, hw_decode: true },
                )
            }
            Kind::AppAudio => {
                self.audio_apps = ferrous_capture::list_audio_apps();
                let process = self.audio_apps.first().cloned().unwrap_or_default();
                ("Application Audio".into(), SourceConfig::ApplicationAudio { process })
            }
            Kind::Text => (
                "Text".into(),
                SourceConfig::Text {
                    text: "Hello!".into(),
                    from_file: None,
                    font: String::new(),
                    size: 72.0,
                    bgra: [255, 255, 255, 255],
                    outline: ([0, 0, 0, 255], 0),
                    background: [0, 0, 0, 0],
                    align: TextAlign::Left,
                    wrap_width: 0,
                },
            ),
            Kind::Browser => {
                ("Browser".into(), SourceConfig::Browser { url: "https://example.com".into(), width: 800, height: 600, fps: 30, css: String::new() })
            }
            Kind::Scene => {
                let own = self.edit_scene().name.clone();
                let other = self.scenes.scenes.iter().map(|s| s.name.clone()).find(|n| *n != own)?;
                (other.clone(), SourceConfig::Scene { name: other })
            }
            Kind::Link => {
                let first = ferrous_link::discovered().first().map(|a| a.name.clone()).unwrap_or_default();
                ("Ferrous Link".into(), SourceConfig::LinkReceiver { sender: first, pin: String::new() })
            }
            Kind::Color => ("Color".into(), SourceConfig::Color { bgra: [0x3d, 0x7a, 0xff, 255], width: 400, height: 300 }),
            Kind::Pattern => ("Test Pattern".into(), SourceConfig::TestPattern { width: cw as u32, height: ch as u32 }),
            Kind::Plugin(id, name) => (name.clone(), SourceConfig::Plugin { plugin: id.clone(), settings: String::new() }),
            Kind::Obs(id, name) => (name.clone(), SourceConfig::ObsPlugin { type_id: id.clone(), name: name.clone(), settings: String::new() }),
        })
    }

    /// Draws the Add Source window and carries out what it asks for.
    pub(super) fn add_source_window(&mut self, ctx: &egui::Context) {
        use crate::add_source::{Catalog, Existing, Kind, Outcome};
        if !self.add_source.open {
            return;
        }
        let own = self.edit_scene().name.clone();
        let existing: Vec<Existing> = self
            .scenes
            .scenes
            .iter()
            .flat_map(|s| s.items.iter().map(move |i| (s, i)))
            .filter_map(|(s, i)| Some(Existing { id: i.id, name: i.name.clone(), scene: s.name.clone(), kind: Kind::of(&i.source)? }))
            .collect();
        let plugins: Vec<(String, String)> =
            ferrous_plugins::list().into_iter().filter(|(_, _, k)| *k == ferrous_plugins::Kind::VideoSource).map(|(id, name, _)| (id, name)).collect();
        let obs = crate::obs_ui::types();
        let other_scenes = self.scenes.scenes.iter().any(|s| s.name != own);
        let recent = self.settings.ui.recent_sources.clone();
        let cat = Catalog { recent: &recent, existing: &existing, plugins: &plugins, obs: obs.as_deref(), other_scenes };
        let outcome = crate::add_source::show(ctx, &mut self.add_source, &cat);
        let visible = self.add_source.visible;
        let added = match outcome {
            Outcome::None => None,
            Outcome::New(kind, name) => {
                let made = self.make_source(&kind);
                if made.is_some() {
                    let r = &mut self.settings.ui.recent_sources;
                    r.retain(|k| *k != kind.key());
                    r.insert(0, kind.key());
                    r.truncate(8);
                }
                made.map(|(default, cfg)| (name.unwrap_or(default), cfg))
            }
            Outcome::Existing(id) => {
                // A source already in a scene is shown again as a clone of it.
                let original = self.scenes.scenes.iter().flat_map(|s| &s.items).find(|i| i.id == id).map(|i| i.name.clone());
                original.map(|n| (format!("{n} (clone)"), SourceConfig::Clone { source: id }))
            }
        };
        if let Some((name, cfg)) = added {
            let target = self.edit_index();
            let id = self.scenes.add_item_to(target, name, cfg);
            if let Some(item) = self.edit_scene_mut().items.iter_mut().find(|i| i.id == id) {
                item.visible = visible;
            }
            self.pending_fit.insert(id);
            self.selected = Some(id);
        }
    }
}
