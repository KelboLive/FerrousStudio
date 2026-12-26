//! The Scene Transitions dock: how one scene becomes the next, how long it takes, and Studio Mode.

use super::*;
use crate::kit;

impl FerrousApp {
    pub(super) fn transitions_dock(&mut self, ui: &mut egui::Ui) {
        egui::ScrollArea::vertical()
            .id_salt("transitions")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing = Vec2::splat(theme::SPACE_S);
                let size = transition_controls(ui, &mut self.scenes.transition);
                let label = if self.studio_mode {
                    "Exit Studio Mode"
                } else {
                    "Studio Mode"
                };
                if secondary_action(
                    ui,
                    Lead::Icon(Icon::Studio, theme::hue::blue()),
                    label,
                    self.studio_mode,
                    true,
                    size,
                )
                .on_hover_text("Line up the next scene before it goes live.")
                .clicked()
                {
                    self.toggle_studio_mode();
                }
            });
    }
}

impl FerrousApp {
    /// A scene's own transition, from its right-click menu.
    pub(super) fn scene_transition_window(&mut self, ctx: &egui::Context) {
        let Some(name) = &self.scene_transition else {
            return;
        };
        let main = self.scenes.transition.clone();
        // Renamed or deleted meanwhile: there is nothing to set any more.
        let Some(scene) = self.scenes.scenes.iter_mut().find(|s| s.name == *name) else {
            self.scene_transition = None;
            return;
        };
        let mut open = true;
        egui::Window::new("Scene transition")
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .default_pos(ctx.content_rect().center() - Vec2::new(170.0, 200.0))
            .show(ctx, |ui| {
                ui.set_width(340.0);
                ui.spacing_mut().item_spacing = Vec2::splat(theme::SPACE_S);
                ui.label(RichText::new(&scene.name).font(theme::font_display(theme::TYPE_BODY)));
                let mut own = scene.transition.is_some();
                kit::switch(ui, &mut own, "Give this scene its own transition");
                if own != scene.transition.is_some() {
                    scene.transition = own.then_some(main);
                }
                match &mut scene.transition {
                    Some(t) => {
                        transition_controls(ui, t);
                    }
                    None => {
                        kit::note(ui, "It uses the same transition as your other scenes.");
                    }
                }
            });
        let esc = !egui::Popup::is_any_open(ctx) && ctx.input(|i| i.key_pressed(egui::Key::Escape));
        if !open || esc {
            self.scene_transition = None;
        }
    }
}

/// The kind of transition, how long it takes and what else it can be set to. Returns the size of its
/// rows, for one that follows.
fn transition_controls(ui: &mut egui::Ui, transition: &mut ferrous_core::Transition) -> Vec2 {
    let before = transition.kind.clone();
    transition_tiles(ui, &mut transition.kind);
    ui.add_space(theme::SPACE_XS);
    stinger_options(ui, transition);
    if !matches!(transition.kind, TransitionKind::Cut) {
        let r = kit::slider_to(
            ui,
            "Duration",
            &mut transition.duration_ms,
            0..=10_000,
            0..=2000,
            kit::Unit::of(" ms"),
            Some(300),
        );
        // A drag lands on round numbers; typing takes any.
        if r.changed() && r.is_pointer_button_down_on() {
            transition.duration_ms = (transition.duration_ms + 25) / 50 * 50;
        }
    }
    transition_options(ui, &mut transition.kind);
    if matches!(
        transition.kind,
        TransitionKind::Stinger { .. } | TransitionKind::Matte { .. }
    ) {
        let mut percent = (transition.volume * 100.0).round() as u32;
        let r = kit::slider_to(
            ui,
            "Sound",
            &mut percent,
            0..=200,
            0..=100,
            kit::Unit::of(" %"),
            Some(100),
        );
        if r.changed() {
            transition.volume = percent as f32 / 100.0;
        }
        r.on_hover_text("How loud the video's own sound is. Your viewers and recordings hear it.");
    }
    let size = Vec2::new(
        ui.available_width(),
        theme::control_height() + theme::SPACE_XS,
    );
    more_transitions(ui, &mut transition.kind, size);
    settle_new_kind(&before, transition);
    size
}

/// A stinger just chosen starts with one of ours, so there is something to play; leaving one of ours
/// gives back the usual length, which would be far too long for a fade.
fn settle_new_kind(before: &TransitionKind, now: &mut ferrous_core::Transition) {
    if std::mem::discriminant(before) == std::mem::discriminant(&now.kind) {
        return;
    }
    let ours = crate::starter_stingers::STINGERS;
    if matches!(&now.kind, TransitionKind::Stinger { path, .. } if path.as_os_str().is_empty()) {
        if let Err(e) = ours[0].use_in(now) {
            log::warn!("could not save the {} stinger: {e}", ours[0].name);
        }
    } else if matches!(before, TransitionKind::Stinger { path, .. } if ours.iter().any(|s| s.is_playing_from(path)))
    {
        now.duration_ms = ferrous_core::Transition::default().duration_ms;
    }
}

/// Which stinger plays: one of ours, or a video of the user's own.
fn stinger_options(ui: &mut egui::Ui, transition: &mut ferrous_core::Transition) {
    let TransitionKind::Stinger { path, .. } = &transition.kind else {
        return;
    };
    let ours = crate::starter_stingers::STINGERS;
    let playing = ours.iter().position(|s| s.is_playing_from(path));
    let own = (playing.is_none() && !path.as_os_str().is_empty()).then(|| path.clone());
    let mut pick = None;
    let gap = ui.spacing().item_spacing.x;
    let w =
        ((ui.available_width() - gap * (ours.len() as f32 - 1.0)) / ours.len() as f32).min(150.0);
    ui.horizontal(|ui| {
        for (i, s) in ours.iter().enumerate() {
            if stinger_tile(ui, s, playing == Some(i), w).clicked() {
                pick = Some(s);
            }
        }
    });
    if let Some(s) = pick {
        if let Err(e) = s.use_in(transition) {
            log::warn!("could not save the {} stinger: {e}", s.name);
        }
        return;
    }
    let name = own.as_deref().and_then(|p| p.file_name());
    let label = name.map_or("Use my own video".into(), |n| {
        n.to_string_lossy().into_owned()
    });
    let size = Vec2::new(
        ui.available_width(),
        theme::control_height() + theme::SPACE_XS,
    );
    let row = secondary_action(
        ui,
        Lead::Icon(Icon::Folder, theme::hue::blue()),
        &label,
        own.is_some(),
        true,
        size,
    )
    .on_hover_text(
        "A video with a see-through background works best, such as a WebM or MOV stinger.",
    );
    if row.clicked() {
        if let Some(p) = rfd::FileDialog::new()
            .add_filter("Video", &["webm", "mov", "mp4", "mkv"])
            .pick_file()
        {
            if let TransitionKind::Stinger { path, .. } = &mut transition.kind {
                *path = p;
            }
        }
    }
    let longest = transition.duration_ms.max(1);
    if let TransitionKind::Stinger { path, cut_point_ms } = &mut transition.kind {
        if !path.as_os_str().is_empty() {
            kit::slider_to(
                ui,
                "Change scene at",
                cut_point_ms,
                0..=10_000,
                0..=longest,
                kit::Unit::of(" ms"),
                playing.map(|i| ours[i].cut_point_ms),
            )
            .on_hover_text(
                "The moment the video covers the whole picture, so the change is not seen.",
            );
        }
    }
}

/// One of our stingers as a small picture with its name under it.
fn stinger_tile(
    ui: &mut egui::Ui,
    s: &crate::starter_stingers::StarterStinger,
    on: bool,
    w: f32,
) -> egui::Response {
    let picture = w * 9.0 / 16.0;
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, picture + 20.0), Sense::click());
    let image = Rect::from_min_size(rect.min, Vec2::new(w, picture));
    let (p, radius) = (ui.painter(), theme::radius_control());
    let lit = kit::lit(ui, &resp);
    if let Some(tex) = stinger_thumb(ui.ctx(), s) {
        let dim = 0.82 + 0.18 * if on { 1.0 } else { lit };
        egui::Image::new(egui::load::SizedTexture::new(tex.id(), image.size()))
            .corner_radius(radius)
            .tint(Color32::from_gray((255.0 * dim) as u8))
            .paint_at(ui, image);
    }
    if on {
        p.rect_stroke(
            image,
            radius,
            Stroke::new(2.0, theme::accent()),
            StrokeKind::Inside,
        );
    }
    if resp.has_focus() {
        p.rect_stroke(image, radius, theme::focus_ring(), StrokeKind::Outside);
    }
    let font = if on {
        theme::font_display(theme::TYPE_MICRO)
    } else {
        theme::font_ui(theme::TYPE_MICRO)
    };
    p.text(
        Pos2::new(rect.center().x, rect.bottom() - 8.0),
        Align2::CENTER_CENTER,
        s.name,
        font,
        theme::text(),
    );
    resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::RadioButton, true, on, s.name));
    resp
}

/// The picture of one of our stingers, decoded once.
fn stinger_thumb(
    ctx: &egui::Context,
    s: &crate::starter_stingers::StarterStinger,
) -> Option<egui::TextureHandle> {
    let id = egui::Id::new(("stinger_thumb", s.id));
    if let Some(t) = ctx.data(|d| d.get_temp::<egui::TextureHandle>(id)) {
        return Some(t);
    }
    let img = image::load_from_memory(s.thumb).ok()?.to_rgba8();
    let size = [img.width() as usize, img.height() as usize];
    let img = egui::ColorImage::from_rgba_unmultiplied(size, &img);
    let tex = ctx.load_texture(s.id, img, egui::TextureOptions::LINEAR);
    ctx.data_mut(|d| d.insert_temp(id, tex.clone()));
    Some(tex)
}

/// The icon and colour a transition has wherever it is shown.
pub(super) fn transition_look(kind: &TransitionKind) -> (Icon, Color32) {
    use theme::hue;
    match kind {
        TransitionKind::Cut => (Icon::Cut, hue::pink()),
        TransitionKind::Fade => (Icon::Fade, hue::violet()),
        TransitionKind::FadeToColor { .. } => (Icon::Color, hue::pink()),
        TransitionKind::Swipe { .. } => (Icon::Swipe, hue::blue()),
        TransitionKind::Slide { .. } => (Icon::Slide, hue::cyan()),
        TransitionKind::Stinger { .. } => (Icon::Media, hue::amber()),
        TransitionKind::Matte { .. } => (Icon::Layers, hue::teal()),
        TransitionKind::Luma { .. } => (Icon::Wipe, hue::green()),
    }
}

/// The transitions that have a tile of their own; the rest are under "More transitions".
fn everyday(kind: &TransitionKind) -> bool {
    matches!(
        kind,
        TransitionKind::Cut
            | TransitionKind::Fade
            | TransitionKind::Slide { .. }
            | TransitionKind::Stinger { .. }
    )
}

/// The row that opens the less common transitions. While one of them is in use it carries that one's
/// name and icon, so the dock always says what will happen.
fn more_transitions(ui: &mut egui::Ui, kind: &mut TransitionKind, size: Vec2) {
    let on = !everyday(kind);
    let (icon, hue) = if on {
        transition_look(kind)
    } else {
        (Icon::Grid, theme::hue::green())
    };
    let label = if on {
        kind.label()
    } else if size.x < 190.0 {
        "More"
    } else {
        "More transitions"
    };
    let caret = Icon::CaretDown.glyph().to_string();
    let row = secondary_action_with(ui, Lead::Icon(icon, hue), label, &caret, on, true, size);
    egui::Popup::menu(&row).show(|ui| {
        ui.set_min_width(190.0);
        for k in TransitionKind::all().into_iter().filter(|k| !everyday(k)) {
            let same = std::mem::discriminant(&k) == std::mem::discriminant(kind);
            let text = menu_text(transition_look(&k).0, k.label());
            if ui.selectable_label(same, text).clicked() {
                if !same {
                    *kind = k;
                }
                ui.close();
            }
        }
    });
}

/// The everyday transitions as tiles, two or three across.
fn transition_tiles(ui: &mut egui::Ui, kind: &mut TransitionKind) {
    let tiles: Vec<TransitionKind> = TransitionKind::all().into_iter().filter(everyday).collect();
    let gap = ui.spacing().item_spacing.x;
    let columns = if ui.available_width() >= 300.0 { 4 } else { 2 };
    let w = (ui.available_width() - gap * (columns as f32 - 1.0)) / columns as f32;
    for row in tiles.chunks(columns) {
        ui.horizontal(|ui| {
            for k in row {
                let ((icon, hue), name) = (transition_look(k), k.label());
                let on = std::mem::discriminant(k) == std::mem::discriminant(kind);
                let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, 62.0), Sense::click());
                let radius = theme::radius_control();
                let p = ui.painter();
                let fill = if resp.is_pointer_button_down_on() {
                    theme::pressed_fill()
                } else {
                    let rest = if on {
                        theme::selected_fill()
                    } else {
                        theme::control_fill()
                    };
                    rest.lerp_to_gamma(theme::hover_fill(), crate::kit::lit(ui, &resp))
                };
                p.rect_filled(rect, radius, fill);
                theme::raise(p, rect, radius);
                if on {
                    p.rect_stroke(
                        rect,
                        radius,
                        Stroke::new(2.0, theme::accent()),
                        StrokeKind::Inside,
                    );
                }
                icons::wash_tile(
                    p,
                    Rect::from_center_size(rect.center() - Vec2::new(0.0, 9.0), Vec2::splat(28.0)),
                    icon,
                    hue,
                );
                p.text(
                    rect.center() + Vec2::new(0.0, 17.0),
                    Align2::CENTER_CENTER,
                    name,
                    if on {
                        theme::font_display(theme::TYPE_MICRO)
                    } else {
                        theme::font_ui(theme::TYPE_MICRO)
                    },
                    theme::text(),
                );
                if resp.has_focus() {
                    p.rect_stroke(rect, radius, theme::focus_ring(), StrokeKind::Inside);
                }
                resp.widget_info(|| {
                    egui::WidgetInfo::selected(egui::Role::RadioButton, true, on, name)
                });
                if resp.clicked() && !on {
                    *kind = k.clone();
                }
            }
        });
    }
}
