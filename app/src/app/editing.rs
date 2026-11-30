use super::*;

impl FerrousApp {
    /// Adds a new source of `kind` to the scene being edited, as the Add
    /// Source window would. Returns its id (`None` if a file picker was cancelled).
    pub(super) fn add_source_kind(&mut self, kind: crate::add_source::Kind) -> Option<u64> {
        let (name, cfg) = self.make_source(&kind)?;
        let r = &mut self.settings.ui.recent_sources;
        r.retain(|k| *k != kind.key());
        r.insert(0, kind.key());
        r.truncate(8);
        let target = self.edit_index();
        let id = self.scenes.add_item_to(target, name, cfg);
        self.pending_fit.insert(id);
        self.selected = Some(id);
        Some(id)
    }

    /// The Sources list of an empty scene: big tiles for the common things.
    pub(super) fn empty_sources(&mut self, ui: &mut egui::Ui) {
        use crate::add_source::Kind;
        ui.label(RichText::new("What do you want to show?").strong());
        let tiles: [(&str, &str, Kind, &str); 6] = [
            ("🖥", "My screen", Kind::Display, "Everything on your monitor."),
            ("🪟", "A window", Kind::Window, "One program's window."),
            ("🎮", "A game", Kind::Game, "A game that's running (best quality for games)."),
            ("📷", "Camera", Kind::Camera, "A webcam or capture card."),
            ("🔤", "Text", Kind::Text, "A caption or title."),
            ("🖼", "Picture", Kind::Image, "A logo or any image file."),
        ];
        let w = (ui.available_width() - ui.spacing().item_spacing.x) / 2.0;
        let mut pick = None;
        for row in tiles.chunks(2) {
            ui.horizontal(|ui| {
                for (icon, label, kind, tip) in row {
                    // Painted by hand so the icon and the label are each centred.
                    let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, 56.0), Sense::click());
                    let resp = resp.on_hover_text(*tip);
                    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, *label));
                    let fill = if resp.is_pointer_button_down_on() {
                        theme::surface().gamma_multiply(0.8)
                    } else if resp.hovered() {
                        theme::surface().lerp_to_gamma(Color32::WHITE, 0.1)
                    } else {
                        theme::surface()
                    };
                    let p = ui.painter();
                    p.rect_filled(rect, 8.0, fill);
                    if resp.hovered() {
                        p.rect_stroke(rect, 8.0, Stroke::new(1.0, theme::accent()), StrokeKind::Inside);
                    }
                    if resp.has_focus() {
                        // The hand-painted tiles need their own keyboard focus ring.
                        p.rect_stroke(rect, 8.0, widgets::focus_stroke(), StrokeKind::Inside);
                    }
                    p.text(rect.center() - Vec2::new(0.0, 10.0), Align2::CENTER_CENTER, icon, egui::FontId::proportional(20.0), theme::text());
                    p.text(rect.center() + Vec2::new(0.0, 16.0), Align2::CENTER_CENTER, label, egui::FontId::proportional(13.0), theme::text());
                    if resp.clicked() {
                        pick = Some(kind.clone());
                    }
                }
            });
        }
        if ui.small_button("More kinds…").clicked() {
            self.add_source.open();
        }
        if let Some(k) = pick {
            self.add_source_kind(k);
        }
        ui.add_space(4.0);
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
            let Some(((w, h), _)) = self.engine.source_info(id) else { continue };
            if w == 0 || h == 0 {
                continue;
            }
            let place = self.pending_place.remove(&id).unwrap();
            let t = match place {
                Place::Fill => Transform::fit_to(w, h, cw as u32, ch as u32),
                Place::Corner(frac) => {
                    let s = cw * frac / w as f32;
                    let margin = cw * 0.02;
                    Transform { x: cw - w as f32 * s - margin, y: ch - h as f32 * s - margin, scale_x: s, scale_y: s, ..Transform::default() }
                }
                Place::Center => Transform { x: (cw - w as f32) / 2.0, y: (ch - h as f32) / 2.0, ..Transform::default() },
            };
            if let Some(it) = self.item_mut(id) {
                it.transform = t;
            }
        }
    }
}
