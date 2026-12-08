//! Scenes dock, scene templates and pending template placement.
//!
//! Split out of `app` (see `docs/APP-SPLIT-PLAN.md`); the bodies are unchanged.

// Child modules share the parent's imports and private helpers.
use super::*;

/// Where a template puts a source once its size is known.
#[derive(Clone, Copy)]
pub(super) enum Place {
    /// Fill the canvas (letterboxed).
    Fill,
    /// A corner picture this fraction of the canvas wide.
    Corner(f32),
    /// Centred, at its own size.
    Center,
}

/// A starting point for a new scene.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Template {
    Blank,
    Screen,
    Chatting,
    Gameplay,
    Tutorial,
    StartingSoon,
}

impl Template {
    const ALL: [Template; 5] = [
        Template::Screen,
        Template::Chatting,
        Template::Gameplay,
        Template::Tutorial,
        Template::StartingSoon,
    ];

    fn name(self) -> &'static str {
        match self {
            Template::Blank => "Scene",
            Template::Screen => "Screen",
            Template::Chatting => "Just chatting",
            Template::Gameplay => "Gameplay",
            Template::Tutorial => "Tutorial",
            Template::StartingSoon => "Starting soon",
        }
    }

    fn blurb(self) -> &'static str {
        match self {
            Template::Blank => "An empty scene.",
            Template::Screen => "Your whole screen.",
            Template::Chatting => "Your camera, full screen.",
            Template::Gameplay => "A game with your camera in the corner.",
            Template::Tutorial => "Your screen with your camera in the corner.",
            Template::StartingSoon => "A colour card with a ΓÇ£Starting soonΓÇ¥ message.",
        }
    }
}

pub(super) enum Rename {
    Scene(usize, String),
    Item(u64, String),
}

impl FerrousApp {
    pub(super) fn scenes_dock(&mut self, ui: &mut egui::Ui) {
        theme::card().show(ui, |ui| {
            ui.set_width(ui.available_width());
            widgets::dock_title(ui, "Scenes");
            ui.set_min_height(ui.available_height());
            let list_h = (ui.available_height() - widgets::TOOLBAR_HEIGHT).max(30.0);
            let mut switch_to = None;
            egui::ScrollArea::vertical().id_salt("scenes_list").max_height(list_h).min_scrolled_height(list_h).auto_shrink([false, false]).show(ui, |ui| {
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
                    let mut label = if live { format!("ΓùÅ {}", self.scenes.scenes[i].name) } else { self.scenes.scenes[i].name.clone() };
                    if self.scenes.scenes[i].transition.is_some() {
                        label.push_str("  Γçä");
                    }
                    // One row height, one 8 pt text inset, and the two states the
                    // language defines (docs/UI-POLISH.md ┬º4): hover is a fill lift,
                    // selected is the accent tint plus the rail. Painted by hand so
                    // the inset is the token instead of a button's padding, and so a
                    // long name ellipsises inside the dock rather than widening it.
                    let width = ui.available_width();
                    let (row, r) = ui.allocate_exact_size(
                        Vec2::new(width, theme::control_height()),
                        Sense::click(),
                    );
                    let radius = theme::radius_control();
                    {
                        let p = ui.painter();
                        if current {
                            p.rect_filled(row, radius, theme::selected_fill());
                            theme::selection_rail(p, row, radius, theme::accent());
                        } else if r.hovered() {
                            p.rect_filled(row, radius, theme::hover_fill());
                        }
                        if r.has_focus() {
                            p.rect_stroke(row, radius, theme::focus_ring(), StrokeKind::Inside);
                        }
                    }
                    r.widget_info(|| {
                        egui::WidgetInfo::selected(egui::Role::Button, true, current, &label)
                    });
                    ui.scope_builder(
                        egui::UiBuilder::new()
                            .max_rect(row.shrink2(Vec2::new(theme::SPACE_S, 0.0)))
                            .layout(Layout::left_to_right(Align::Center)),
                        |ui| {
                            ui.add(
                                egui::Label::new(
                                    RichText::new(&label)
                                        .font(theme::font_ui(theme::TYPE_BODY))
                                        .color(theme::text()),
                                )
                                .truncate()
                                .selectable(false),
                            );
                        },
                    );
                    let count = self.scenes.scenes.len();
                    r.context_menu(|ui| {
                        ui.set_min_width(210.0);
                        if ui.button("Γ£Å  Rename").clicked() {
                            self.rename = Some(Rename::Scene(i, self.scenes.scenes[i].name.clone()));
                            ui.close();
                        }
                        if ui.button("Γºë  Duplicate").on_hover_text("Copies the scene. Screens, cameras and other live sources become clones of the originals, so nothing is captured twice.").clicked() {
                            if let Some(at) = self.scenes.duplicate_scene(i) {
                                self.history_note_scene_added(at);
                            }
                            ui.close();
                        }
                        ui.separator();
                        if ui.add_enabled(i > 0, egui::Button::new("Γû▓  Move up")).clicked() {
                            self.scenes.move_scene(i, -1);
                            ui.close();
                        }
                        if ui.add_enabled(i + 1 < count, egui::Button::new("Γû╝  Move down")).clicked() {
                            self.scenes.move_scene(i, 1);
                            ui.close();
                        }
                        ui.separator();
                        ui.menu_button("Γçä  Transition", |ui| {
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
                        if ui.add_enabled(count > 1, egui::Button::new(RichText::new("≡ƒùæ  Delete").color(theme::live()))).on_hover_text("Ctrl+Z brings it back.").clicked() {
                            let name = self.scenes.scenes[i].name.clone();
                            self.scenes.remove_scene(i);
                            self.studio_scene = self.studio_scene.min(self.scenes.scenes.len() - 1);
                            self.toast_undo(format!("Deleted scene ΓÇ£{name}ΓÇ¥"));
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
            });
            if let Some(i) = switch_to {
                if self.studio_mode {
                    self.studio_scene = i;
                } else {
                    self.scenes.current = i;
                }
                self.selected = None;
            }
            let can_remove = self.scenes.scenes.len() > 1;
            let at = self.edit_index();
            let n = self.scenes.scenes.len();
            widgets::toolbar(ui, 5, |ui, tb| {
                let mut template = None;
                let add = tb.icon(ui, Icon::Plus, "New scene (empty or from a template)", true);
                egui::Popup::menu(&add).show(|ui| {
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
                if tb.icon(ui, Icon::Trash, "Remove scene", can_remove).clicked() {
                    let i = self.edit_index();
                    let name = self.scenes.scenes[i].name.clone();
                    self.scenes.remove_scene(i);
                    self.studio_scene = self.studio_scene.min(self.scenes.scenes.len() - 1);
                    self.toast_undo(format!("Deleted scene ΓÇ£{name}ΓÇ¥"));
                }
                if tb.icon(ui, Icon::ArrowUp, "Move scene up", at > 0).clicked() {
                    if let Some(to) = self.scenes.move_scene(at, -1) {
                        if self.studio_mode && self.studio_scene == at {
                            self.studio_scene = to;
                        }
                    }
                }
                if tb.icon(ui, Icon::ArrowDown, "Move scene down", at + 1 < n).clicked() {
                    if let Some(to) = self.scenes.move_scene(at, 1) {
                        if self.studio_mode && self.studio_scene == at {
                            self.studio_scene = to;
                        }
                    }
                }
                if tb.button(ui, "Γ£Å", "Rename (or double-click)", true).clicked() {
                    let i = self.edit_index();
                    self.rename = Some(Rename::Scene(i, self.scenes.scenes[i].name.clone()));
                }
            });
        });
    }

    /// Makes a freshly added scene the one being edited.
    fn history_note_scene_added(&mut self, at: usize) {
        if self.studio_mode {
            self.studio_scene = at;
        } else {
            self.scenes.current = at;
        }
        self.selected = None;
    }

    /// A new scene, made current, from a template.
    pub(super) fn add_scene_from_template(&mut self, t: Template) {
        use crate::add_source::Kind;
        let mut name = t.name().to_string();
        let mut n = 2;
        while self.scenes.scenes.iter().any(|s| s.name == name) {
            name = format!("{} {n}", t.name());
            n += 1;
        }
        let idx = self.scenes.add_scene(name.clone());
        self.history_note_scene_added(idx);
        let add = |app: &mut Self, kind: Kind, place: Place| {
            if let Some(id) = app.add_source_kind(kind) {
                app.pending_fit.remove(&id);
                app.pending_place.insert(id, place);
            }
        };
        match t {
            Template::Blank => self.rename = Some(Rename::Scene(idx, name)),
            Template::Screen => add(self, Kind::Display, Place::Fill),
            Template::Chatting => add(self, Kind::Camera, Place::Fill),
            Template::Gameplay => {
                add(self, Kind::Game, Place::Fill);
                add(self, Kind::Camera, Place::Corner(0.22));
            }
            Template::Tutorial => {
                add(self, Kind::Display, Place::Fill);
                add(self, Kind::Camera, Place::Corner(0.2));
            }
            Template::StartingSoon => {
                // A colour card the size of the canvas, so it fills the picture.
                let (cw, ch) = self.canvas_size();
                if let Some(id) = self.add_source_kind(Kind::Color) {
                    self.pending_fit.remove(&id);
                    if let Some(it) = self.item_mut(id) {
                        if let SourceConfig::Color { width, height, .. } = &mut it.source {
                            (*width, *height) = (cw as u32, ch as u32);
                        }
                        it.transform = Transform::default();
                    }
                }
                if let Some(id) = self.add_source_kind(Kind::Text) {
                    self.pending_fit.remove(&id);
                    if let Some(it) = self.item_mut(id) {
                        it.name = "Starting soon".into();
                        if let SourceConfig::Text { text, size, .. } = &mut it.source {
                            *text = "Starting soonΓÇª".into();
                            *size = 120.0;
                        }
                    }
                    self.pending_place.insert(id, Place::Center);
                }
            }
        }
        self.selected = None;
    }

    /// Moves template sources to their places once the engine knows their size.
    pub(super) fn place_pending(&mut self) {
        let (cw, ch) = self.canvas_size();
        let ids: Vec<u64> = self.pending_place.keys().copied().collect();
        for id in ids {
            if self.item_mut(id).is_none() {
                self.pending_place.remove(&id);
                continue;
            }
            let Some(((w, h), _)) = self.engine.source_info(id) else {
                continue;
            };
            if w == 0 || h == 0 {
                continue;
            }
            let place = self.pending_place.remove(&id).unwrap();
            let t = match place {
                Place::Fill => Transform::fit_to(w, h, cw as u32, ch as u32),
                Place::Corner(frac) => {
                    let s = cw * frac / w as f32;
                    let margin = cw * 0.02;
                    Transform {
                        x: cw - w as f32 * s - margin,
                        y: ch - h as f32 * s - margin,
                        scale_x: s,
                        scale_y: s,
                        ..Transform::default()
                    }
                }
                Place::Center => Transform {
                    x: (cw - w as f32) / 2.0,
                    y: (ch - h as f32) / 2.0,
                    ..Transform::default()
                },
            };
            if let Some(it) = self.item_mut(id) {
                it.transform = t;
            }
        }
    }
}
