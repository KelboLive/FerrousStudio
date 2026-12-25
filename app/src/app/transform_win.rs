//! Edit Transform: the exact place, size, turn and crop of what is selected.

use super::selection::{map_between, Target};
use super::sources::SourceAction;
use super::*;

/// One number: its label in front, the unit behind. Returns the new value when it was changed.
fn number(
    ui: &mut egui::Ui,
    label: &str,
    value: f32,
    range: std::ops::RangeInclusive<f32>,
    unit: &str,
    decimals: usize,
) -> Option<f32> {
    let mut v = value;
    let w = ui.available_width();
    let changed = ui
        .add_sized(
            Vec2::new(w, theme::control_height_compact()),
            egui::DragValue::new(&mut v)
                .prefix(format!("{label}  "))
                .suffix(unit)
                .range(range)
                .max_decimals(decimals)
                .speed(if decimals > 0 { 0.25 } else { 1.0 }),
        )
        .on_hover_text("Drag sideways, or click to type")
        .changed();
    (changed && v != value).then_some(v)
}

fn heading(ui: &mut egui::Ui, text: &str) {
    ui.add_space(theme::SPACE_S);
    ui.label(RichText::new(text).color(theme::muted()));
}

/// The nine points a position can be read from.
fn anchor_picker(ui: &mut egui::Ui, at: &mut (f32, f32)) {
    const SIDE: f32 = 64.0;
    let (rect, resp) = ui.allocate_exact_size(Vec2::splat(SIDE), Sense::click());
    let p = ui.painter();
    p.rect_filled(rect, 7.0, theme::well());
    let inner = rect.shrink(13.0);
    p.rect_stroke(
        inner,
        0.0,
        Stroke::new(1.0, theme::border()),
        StrokeKind::Middle,
    );
    let hover = resp.hover_pos();
    let mut nearest = None;
    for i in 0..9 {
        let f = ((i % 3) as f32 / 2.0, (i / 3) as f32 / 2.0);
        let c = inner.min + Vec2::new(f.0, f.1) * inner.size();
        let near = hover.is_some_and(|h| (h - c).abs().max_elem() < inner.width() / 4.0);
        if near {
            nearest = Some(f);
        }
        let (r, colour) = if *at == f {
            (5.0, theme::accent())
        } else if near {
            (4.5, theme::text())
        } else {
            (3.0, theme::muted())
        };
        p.circle_filled(c, r, colour);
    }
    if let (true, Some(f)) = (resp.clicked(), nearest) {
        *at = f;
    }
    let names = [
        ["top left", "top", "top right"],
        ["left", "center", "right"],
        ["bottom left", "bottom", "bottom right"],
    ];
    let name = names[(at.1 * 2.0) as usize][(at.0 * 2.0) as usize];
    resp.widget_info(|| {
        egui::WidgetInfo::labeled(egui::Role::Button, true, format!("Measured from {name}"))
    });
    resp.on_hover_text(format!("Position is measured from the {name}"));
}

/// `t` with one point of its box, `at` (0 to 1 across and down), moved to `to`.
fn with_point(t: &Transform, src: (u32, u32), at: (f32, f32), to: (f32, f32)) -> Transform {
    let now = t.point(src.0, src.1, at.0, at.1);
    let mut out = *t;
    out.x += to.0 - now.0;
    out.y += to.1 - now.1;
    out
}

/// `t` at another size (canvas pixels), its point `at` staying where it is.
fn with_size(t: &Transform, src: (u32, u32), at: (f32, f32), size: (f32, f32)) -> Transform {
    let (w, h) = t.output_size(src.0, src.1);
    if w <= 0.0 || h <= 0.0 {
        return *t;
    }
    let held = t.point(src.0, src.1, at.0, at.1);
    let mut out = *t;
    out.scale_x *= size.0.max(1.0) / w;
    out.scale_y *= size.1.max(1.0) / h;
    with_point(&out, src, at, held)
}

impl FerrousApp {
    pub(super) fn edit_transform_window(&mut self, ctx: &egui::Context) {
        if !self.transform_win {
            return;
        }
        let vert = self.editing_vertical();
        let Some(target) = self.target_on(vert) else {
            // Nothing here to edit any more. It comes back for the next one that has a picture.
            if self.selected.is_none() {
                self.transform_win = false;
            }
            return;
        };
        let title = match (&target.ids[..], target.set) {
            (ids, true) if ids.len() > 1 => format!("{} sources", ids.len()),
            (ids, _) => ids
                .first()
                .and_then(|id| self.item_mut(*id).map(|i| i.name.clone()))
                .unwrap_or_default(),
        };
        let mut open = true;
        let mut action = None;
        let mut edited = None;
        egui::Window::new("Edit Transform")
            .id(egui::Id::new("edit_transform"))
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .default_width(330.0)
            .default_pos(ctx.content_rect().left_top() + Vec2::new(24.0, 64.0))
            .show(ctx, |ui| {
                ui.set_width(330.0);
                ui.spacing_mut().item_spacing = Vec2::splat(theme::SPACE_S);
                ui.horizontal(|ui| {
                    ui.label(RichText::new(title).font(theme::font_display(theme::TYPE_BODY)));
                    if vert {
                        ui.label(RichText::new("on the vertical canvas").color(theme::muted()));
                    }
                });
                ui.add_enabled_ui(!target.locked, |ui| {
                    edited = self.transform_fields(ui, &target);
                });
                if target.locked {
                    ui.label(
                        RichText::new("Locked. Unlock it to change these.").color(theme::warn()),
                    );
                }
                ui.add_space(theme::SPACE_XS);
                ui.separator();
                ui.horizontal(|ui| {
                    let on = !target.locked;
                    let group = !target.set || target.ids.len() == 1;
                    for (show, icon, text, a) in [
                        (group, Icon::Fit, "Fit", SourceAction::FitToScreen),
                        (true, Icon::Center, "Center", SourceAction::CenterOnScreen),
                        (
                            !target.set,
                            Icon::Undo,
                            "Reset",
                            SourceAction::ResetTransform,
                        ),
                    ] {
                        let b = egui::Button::new(super::sources::menu_text(icon, text));
                        if show && ui.add_enabled(on, b).clicked() {
                            action = Some(a);
                        }
                    }
                });
            });
        if let Some(t) = edited {
            if target.set {
                self.map_items(vert, &target.ids, map_between(&target.t, &t));
            } else {
                self.set_layout(vert, target.ids[0], target.src, |now| *now = t);
            }
        }
        if let (Some(a), Some(id)) = (action, self.selected) {
            self.source_action(id, a, vert);
        }
        self.transform_win = open;
    }

    /// The fields; the placement they were changed to, if they were.
    fn transform_fields(&mut self, ui: &mut egui::Ui, target: &Target) -> Option<Transform> {
        let (t, src) = (target.t, target.src);
        let mut out = None;
        let anchor_id = egui::Id::new("transform_anchor");
        let mut at: (f32, f32) = ui.data(|d| d.get_temp(anchor_id)).unwrap_or((0.0, 0.0));
        let pair = |ui: &mut egui::Ui, add: &mut dyn FnMut(&mut egui::Ui, usize)| {
            let gap = ui.spacing().item_spacing.x;
            let w = (ui.available_width() - gap) / 2.0;
            ui.horizontal(|ui| {
                for i in 0..2 {
                    ui.allocate_ui(Vec2::new(w, theme::control_height_compact()), |ui| {
                        add(ui, i)
                    });
                }
            });
        };
        let far = -32_768.0..=32_768.0;

        heading(ui, "Position");
        ui.horizontal(|ui| {
            anchor_picker(ui, &mut at);
            ui.vertical(|ui| {
                let now = t.point(src.0, src.1, at.0, at.1);
                if let Some(x) = number(ui, "X", now.0, far.clone(), " px", 1) {
                    out = Some(with_point(&t, src, at, (x, now.1)));
                }
                if let Some(y) = number(ui, "Y", now.1, far.clone(), " px", 1) {
                    out = Some(with_point(&t, src, at, (now.0, y)));
                }
            });
        });
        ui.data_mut(|d| d.insert_temp(anchor_id, at));

        heading(ui, "Size");
        let keep_id = egui::Id::new("transform_keep_shape");
        let mut keep: bool = ui.data(|d| d.get_temp(keep_id)).unwrap_or(true) || target.set;
        let (w, h) = t.output_size(src.0, src.1);
        pair(ui, &mut |ui, i| {
            let (label, v) = if i == 0 { ("W", w) } else { ("H", h) };
            if let Some(v) = number(ui, label, v, 1.0..=32_768.0, " px", 1) {
                let size = match (keep, i) {
                    (true, 0) => (v, h * v / w),
                    (true, _) => (w * v / h, v),
                    (false, 0) => (v, h),
                    (false, _) => (w, v),
                };
                out = Some(with_size(&t, src, at, size));
            }
        });
        if !target.set {
            ui.checkbox(&mut keep, "Keep the shape");
            ui.data_mut(|d| d.insert_temp(keep_id, keep));

            heading(ui, "Turn and flip");
            pair(ui, &mut |ui, i| {
                if i == 0 {
                    if let Some(deg) = number(ui, "Angle", t.rotation, -360.0..=360.0, "°", 1) {
                        out = Some(Transform { rotation: deg, ..t });
                    }
                    return;
                }
                let b = ui.selectable_label(t.flip_x, format!("{}  Flip", Icon::FlipH.glyph()));
                if b.on_hover_text("Mirror left to right").clicked() {
                    out = Some(Transform {
                        flip_x: !t.flip_x,
                        ..t
                    });
                }
                let b = ui.selectable_label(t.flip_y, format!("{}  Flip", Icon::FlipV.glyph()));
                if b.on_hover_text("Mirror top to bottom").clicked() {
                    out = Some(Transform {
                        flip_y: !t.flip_y,
                        ..t
                    });
                }
            });

            heading(ui, "Crop, in the source's own pixels");
            for sides in [[(0, "Left"), (2, "Right")], [(1, "Top"), (3, "Bottom")]] {
                pair(ui, &mut |ui, i| {
                    let (side, label) = sides[i];
                    let other = t.crop[(side + 2) % 4];
                    let all = if side % 2 == 0 { src.0 } else { src.1 };
                    let most = all.saturating_sub(other + 1) as f32;
                    let now = t.crop[side] as f32;
                    if let Some(v) = number(ui, label, now, 0.0..=most, " px", 0) {
                        // The rest of the picture stays put, as when a side is pulled.
                        out = Some(crate::canvas_handles::with_crop_side(
                            &t,
                            src,
                            side,
                            v.round() as u32,
                        ));
                    }
                });
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SRC: (u32, u32) = (400, 200);

    #[test]
    fn a_position_is_read_from_the_chosen_point_even_when_turned() {
        for rotation in [0.0, 90.0, 33.0] {
            let t = Transform {
                x: 10.0,
                y: 20.0,
                rotation,
                ..Default::default()
            };
            for at in [(0.0, 0.0), (0.5, 0.5), (1.0, 1.0)] {
                let moved = with_point(&t, SRC, at, (640.0, 360.0));
                let p = moved.point(SRC.0, SRC.1, at.0, at.1);
                assert!((p.0 - 640.0).abs() < 0.01 && (p.1 - 360.0).abs() < 0.01);
                // Resized, that point is the one that holds still.
                let sized = with_size(&moved, SRC, at, (800.0, 100.0));
                assert_eq!(sized.output_size(SRC.0, SRC.1), (800.0, 100.0));
                let p = sized.point(SRC.0, SRC.1, at.0, at.1);
                assert!((p.0 - 640.0).abs() < 0.01 && (p.1 - 360.0).abs() < 0.01);
            }
        }
    }
}
