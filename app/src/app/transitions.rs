//! The Scene Transitions dock: how one scene becomes the next, how long it takes, and Studio Mode.

use super::*;

impl FerrousApp {
    pub(super) fn transitions_dock(&mut self, ui: &mut egui::Ui) {
        egui::ScrollArea::vertical()
            .id_salt("transitions")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing = Vec2::splat(theme::SPACE_S);
                transition_tiles(ui, &mut self.scenes.transition.kind);
                ui.add_space(theme::SPACE_XS);
                let transition = &mut self.scenes.transition;
                if !matches!(transition.kind, TransitionKind::Cut) {
                    ui.horizontal(|ui| {
                        // A narrow dock keeps the value; the slider under it says what it is.
                        if ui.available_width() > 140.0 {
                            ui.label(RichText::new("Duration").color(theme::muted()));
                        }
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            let v = ui.visuals_mut();
                            v.widgets.inactive.weak_bg_fill = Color32::TRANSPARENT;
                            ui.add(
                                egui::DragValue::new(&mut transition.duration_ms)
                                    .range(0..=10_000)
                                    .speed(10)
                                    .suffix(" ms"),
                            );
                        });
                    });
                    ui.spacing_mut().slider_width = ui.available_width();
                    ui.add(
                        egui::Slider::new(&mut transition.duration_ms, 0..=2000)
                            .clamping(egui::SliderClamping::Never)
                            .step_by(50.0)
                            .show_value(false),
                    );
                }
                transition_options(ui, &mut transition.kind);
                ui.menu_button("More transitions", |ui| {
                    for kind in TransitionKind::all() {
                        let same = std::mem::discriminant(&kind)
                            == std::mem::discriminant(&self.scenes.transition.kind);
                        if ui.selectable_label(same, kind.label()).clicked() {
                            if !same {
                                self.scenes.transition.kind = kind;
                            }
                            ui.close();
                        }
                    }
                });
                ui.add_space(theme::SPACE_XS);
                let label = if self.studio_mode {
                    "Exit Studio Mode"
                } else {
                    "Studio Mode"
                };
                if widgets::action_button(
                    ui,
                    Some(Icon::Studio),
                    label,
                    Tone::Ghost,
                    self.studio_mode,
                    theme::control_height() + theme::SPACE_XS,
                )
                .on_hover_text("Line up the next scene before it goes live.")
                .clicked()
                {
                    self.toggle_studio_mode();
                }
            });
    }
}

/// The everyday transitions as tiles, two or three across.
fn transition_tiles(ui: &mut egui::Ui, kind: &mut TransitionKind) {
    let all = TransitionKind::all();
    let tiles: Vec<(Icon, &str, TransitionKind)> = all
        .into_iter()
        .filter_map(|k| {
            Some(match k {
                TransitionKind::Cut => (Icon::Cut, "Cut", k),
                TransitionKind::Fade => (Icon::Fade, "Fade", k),
                TransitionKind::Slide { .. } => (Icon::Slide, "Slide", k),
                TransitionKind::Stinger { .. } => (Icon::Media, "Stinger", k),
                _ => return None,
            })
        })
        .collect();
    let gap = ui.spacing().item_spacing.x;
    let columns = if ui.available_width() >= 300.0 { 4 } else { 2 };
    let w = (ui.available_width() - gap * (columns as f32 - 1.0)) / columns as f32;
    for row in tiles.chunks(columns) {
        ui.horizontal(|ui| {
            for (icon, name, k) in row {
                let on = std::mem::discriminant(k) == std::mem::discriminant(kind);
                let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, 56.0), Sense::click());
                let radius = theme::radius_control();
                let p = ui.painter();
                let fill = if resp.is_pointer_button_down_on() {
                    theme::pressed_fill()
                } else if resp.hovered() {
                    theme::hover_fill()
                } else if on {
                    theme::selected_fill()
                } else {
                    theme::control_fill()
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
                icons::paint(
                    p,
                    Rect::from_center_size(rect.center() - Vec2::new(0.0, 9.0), Vec2::splat(20.0)),
                    *icon,
                    if on { theme::accent() } else { theme::muted() },
                );
                p.text(
                    rect.center() + Vec2::new(0.0, 14.0),
                    Align2::CENTER_CENTER,
                    *name,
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
                    egui::WidgetInfo::selected(egui::Role::RadioButton, true, on, *name)
                });
                if resp.clicked() && !on {
                    *kind = k.clone();
                }
            }
        });
    }
}
