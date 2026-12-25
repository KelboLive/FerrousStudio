//! Scenes dock, scene templates and pending template placement.
//!
//! Split out of `app` (see `docs/archive/APP-SPLIT-PLAN.md`); the bodies are unchanged.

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
            Template::StartingSoon => "A colour card with a “Starting soon” message.",
        }
    }
}

pub(super) enum Rename {
    Scene(usize, String),
    Item(u64, String),
}

/// Puts the caret in a name field with the old name selected, so typing replaces it.
pub(super) fn start_rename(ctx: &egui::Context, field: &egui::Response, name: &str) {
    field.request_focus();
    let mut state = egui::text_edit::TextEditState::load(ctx, field.id).unwrap_or_default();
    let all = egui::text::CCursorRange::two(
        egui::text::CCursor::new(0),
        egui::text::CCursor::new(name.chars().count()),
    );
    state.cursor.set_char_range(Some(all));
    state.store(ctx, field.id);
}

/// One scene's row: tall enough for its picture.
const SCENE_ROW_H: f32 = 46.0;

impl FerrousApp {
    /// A small map of a scene: each visible source where it sits, in its own colour.
    ///
    /// Drawn from the arrangement, not rendered: live thumbnails would make the graphics card
    /// compose every scene all the time, while this costs a few rectangles.
    fn scene_thumb(&self, ui: &egui::Ui, rect: Rect, scene: usize) {
        let painter = ui.painter().with_clip_rect(rect.intersect(ui.clip_rect()));
        painter.rect_filled(rect, 6.0, theme::bg());
        let (cw, ch) = self.canvas_size();
        let k = Vec2::new(rect.width() / cw.max(1.0), rect.height() / ch.max(1.0));
        let Some(scene) = self.scenes.scenes.get(scene) else {
            return;
        };
        // In draw order, a group's members where the group puts them.
        for (item, group) in scene.walk().filter(|(i, _)| i.visible).take(12) {
            let (icon, colour) = super::sources::source_look(&item.source);
            let t = &group.map.apply(&item.transform);
            let (w, h) = match self.engine.source_info(item.id) {
                Some(((w, h), _)) if w > 0 && h > 0 => (
                    w.saturating_sub(t.crop[0] + t.crop[2]) as f32 * t.scale_x,
                    h.saturating_sub(t.crop[1] + t.crop[3]) as f32 * t.scale_y,
                ),
                // Never shown yet, so its size is unknown: assume it fills the canvas.
                _ => (cw, ch),
            };
            let at = Rect::from_min_size(
                rect.min + Vec2::new(t.x * k.x, t.y * k.y),
                Vec2::new(w * k.x, h * k.y),
            )
            .intersect(rect);
            if at.width() < 2.0 || at.height() < 2.0 {
                continue;
            }
            let radius = if at.width() > rect.width() * 0.9 {
                6.0
            } else {
                3.0
            };
            painter.rect_filled(at.shrink(0.5), radius, theme::tint(colour, 0.38));
            let side = (at.width().min(at.height()) * 0.6).min(15.0);
            if side >= 7.0 {
                icons::paint(
                    &painter,
                    Rect::from_center_size(at.center(), Vec2::splat(side)),
                    icon,
                    colour,
                );
            }
        }
    }

    pub(super) fn scenes_dock(&mut self, ui: &mut egui::Ui) {
        theme::card().show(ui, |ui| {
            ui.set_width(ui.available_width());
            widgets::dock_title(ui, "Scenes");
            ui.set_min_height(ui.available_height());
            let in_header = self.header_free
                && widgets::header_fits(header_bar(ui), 56.0, GRIP_W, 4);
            let reserve = if in_header {
                0.0
            } else {
                widgets::TOOLBAR_HEIGHT
            };
            let list_h = (ui.available_height() - reserve).max(30.0);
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
                                start_rename(ui.ctx(), &r, buf);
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
                    let name = self.scenes.scenes[i].name.clone();
                    let on_air = self.scenes.current == i && self.engine.is_streaming();
                    // What the row says on its right, in words as well as colour.
                    let tag = if on_air || live {
                        Some(("Live", theme::live()))
                    } else if self.studio_mode && current {
                        Some(("Next", theme::ok()))
                    } else {
                        None
                    };
                    let label = match tag {
                        Some((word, _)) => format!("{name} ({word})"),
                        None => name.clone(),
                    };
                    let width = ui.available_width();
                    let (row, r) =
                        ui.allocate_exact_size(Vec2::new(width, SCENE_ROW_H), Sense::click());
                    let radius = theme::radius_control();
                    if current {
                        ui.painter().rect_filled(row, radius, theme::selected_fill());
                        theme::selection_rail(ui.painter(), row, radius, theme::accent());
                        theme::raise(ui.painter(), row, radius);
                    } else if r.hovered() {
                        ui.painter().rect_filled(row, radius, theme::hover_fill());
                    }
                    if r.has_focus() {
                        ui.painter()
                            .rect_stroke(row, radius, theme::focus_ring(), StrokeKind::Inside);
                    }
                    r.widget_info(|| {
                        egui::WidgetInfo::selected(egui::Role::Button, true, current, &label)
                    });
                    // A picture of the arrangement when there is room for the name beside it.
                    let mut left = row.left() + theme::SPACE_S;
                    if width >= 150.0 {
                        let thumb = Rect::from_min_size(
                            egui::pos2(row.left() + 6.0, row.center().y - 17.0),
                            Vec2::new(60.0, 34.0),
                        );
                        self.scene_thumb(ui, thumb, i);
                        if let Some((_, colour)) = tag.or(current.then_some(("", theme::accent())))
                        {
                            ui.painter().rect_stroke(
                                thumb,
                                6.0,
                                Stroke::new(2.0, colour),
                                StrokeKind::Outside,
                            );
                        }
                        left = thumb.right() + theme::SPACE_M;
                    }
                    let mut right = row.right() - theme::SPACE_S;
                    if let Some((word, colour)) = tag {
                        let ink = theme::on(colour);
                        let galley = ui.painter().layout_no_wrap(
                            word.to_owned(),
                            theme::font_display(theme::TYPE_MICRO),
                            ink,
                        );
                        let chip = Rect::from_min_size(
                            egui::pos2(right - galley.size().x - 12.0, row.center().y - 9.5),
                            Vec2::new(galley.size().x + 12.0, 19.0),
                        );
                        ui.painter().rect_filled(chip, 5.0, colour);
                        ui.painter()
                            .galley(chip.center() - galley.size() / 2.0, galley, ink);
                        right = chip.left() - theme::SPACE_S;
                    } else if self.scenes.scenes[i].transition.is_some() {
                        icons::paint(
                            ui.painter(),
                            Rect::from_center_size(
                                egui::pos2(right - 8.0, row.center().y),
                                Vec2::splat(15.0),
                            ),
                            Icon::Swaps,
                            theme::muted(),
                        );
                        right -= 24.0;
                    }
                    let mut job = egui::text::LayoutJob::simple(
                        name,
                        if current {
                            theme::font_display(theme::TYPE_BODY)
                        } else {
                            theme::font_ui(theme::TYPE_BODY)
                        },
                        theme::text(),
                        (right - left).max(1.0),
                    );
                    job.wrap.max_rows = 1;
                    job.wrap.break_anywhere = true;
                    let galley = ui.painter().layout_job(job);
                    ui.painter().galley(
                        egui::pos2(left, row.center().y - galley.size().y / 2.0),
                        galley,
                        theme::text(),
                    );
                    let count = self.scenes.scenes.len();
                    r.context_menu(|ui| {
                        ui.set_min_width(210.0);
                        if ui.button("Rename").clicked() {
                            self.rename = Some(Rename::Scene(i, self.scenes.scenes[i].name.clone()));
                            ui.close();
                        }
                        if ui.button("Duplicate").on_hover_text("Copies the scene. Screens, cameras and other live sources become clones of the originals, so nothing is captured twice.").clicked() {
                            if let Some(at) = self.scenes.duplicate_scene(i) {
                                self.history_note_scene_added(at);
                            }
                            ui.close();
                        }
                        ui.separator();
                        if ui.add_enabled(i > 0, egui::Button::new("Move up")).clicked() {
                            self.scenes.move_scene(i, -1);
                            ui.close();
                        }
                        if ui.add_enabled(i + 1 < count, egui::Button::new("Move down")).clicked() {
                            self.scenes.move_scene(i, 1);
                            ui.close();
                        }
                        ui.separator();
                        ui.menu_button("Transition", |ui| {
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
                        if ui.add_enabled(count > 1, egui::Button::new(RichText::new("Delete").color(theme::live()))).on_hover_text("Ctrl+Z brings it back.").clicked() {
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
            let tools = |ui: &mut egui::Ui, tb: &widgets::Toolbar| {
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
                    self.toast_undo(format!("Deleted scene “{name}”"));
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
            };
            if in_header {
                widgets::header_toolbar(ui, header_bar(ui), GRIP_W, 4, tools);
            } else {
                widgets::toolbar(ui, 4, tools);
            }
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
                            *text = "Starting soon…".into();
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
