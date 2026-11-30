use super::*;

/// The preview rate for this frame. While recording or streaming, an uncapped preview is halved to
/// 30 fps (unless the user turned that off); a user-chosen 15/30 is kept, and 60 is capped at 30.
fn preview_rate(ui: &ferrous_core::UiSettings, live: bool) -> u32 {
    if !(live && ui.preview_30_while_live) {
        return ui.preview_max_fps;
    }
    match ui.preview_max_fps {
        0 => 30,
        fps => fps.min(30),
    }
}

impl FerrousApp {
    /// Tells the engine what preview the UI will actually show: none while
    /// disabled, minimised or with no preview dock on screen; otherwise at
    /// the size it was drawn last frame and at the chosen rate.
    pub(super) fn sync_preview_config(&mut self, ctx: &egui::Context) {
        let minimised = ctx.input(|i| i.viewport().minimized.unwrap_or(false));
        let live = self.engine.is_recording() || self.engine.is_streaming();
        let (main_px, vert_px) = std::mem::take(&mut self.preview_px);
        let (cw, _) = self.canvas_size();
        let vw = self.vertical_size().map(|(w, _)| w).unwrap_or(1080.0);
        // Rounded up to 64 px so resizing a dock doesn't change it every frame.
        let fit = |px: u32, max: f32| -> u32 { (px.div_ceil(64) * 64).clamp(160, (max as u32).max(160)) };
        let cfg = ferrous_engine::PreviewConfig {
            enabled: self.settings.ui.preview_enabled && (!minimised || self.projector_open) && (main_px > 0 || vert_px > 0 || self.projector_open),
            // Nothing on screen shows the main canvas (its Preview dock closed, vertical-only): don't
            // draw its preview at all.
            main: main_px > 0 || self.projector_open,
            vertical: vert_px > 0,
            max_fps: preview_rate(&self.settings.ui, live),
            width: if main_px > 0 { fit(main_px, cw) } else { self.preview_sent.map_or(1280, |c| c.width) },
            vertical_width: if vert_px > 0 { fit(vert_px, vw) } else { self.preview_sent.map_or(720, |c| c.vertical_width) },
        };
        if self.preview_sent != Some(cfg) {
            self.engine.set_preview_config(cfg);
            self.preview_sent = Some(cfg);
        }
    }

    pub(super) fn vertical_size(&self) -> Option<(f32, f32)> {
        self.engine.settings().video.vertical.map(|(w, h)| ((w & !1) as f32, (h & !1) as f32))
    }

    /// An item's transform and visibility on the main or vertical canvas.
    pub(super) fn layout_of(&self, vert: bool, item: &ferrous_core::SceneItem, size: (u32, u32)) -> (Transform, bool) {
        match (vert, self.vertical_size()) {
            (true, Some((w, h))) => {
                let _ = size;
                let (mw, mh) = self.canvas_size();
                self.edit_scene().vertical_layout(item, (w as u32, h as u32), (mw as u32, mh as u32))
            }
            _ => (item.transform, item.visible),
        }
    }

    pub(super) fn set_layout(&mut self, vert: bool, id: u64, size: (u32, u32), f: impl FnOnce(&mut Transform)) {
        if vert {
            if let Some((w, h)) = self.vertical_size() {
                let _ = size;
                let (mw, mh) = self.canvas_size();
                if let Some(p) = self.edit_scene_mut().vertical_placement_mut(id, (w as u32, h as u32), (mw as u32, mh as u32)) {
                    f(&mut p.transform);
                }
            }
        } else if let Some(item) = self.item_mut(id) {
            f(&mut item.transform);
        }
    }

    pub(super) fn preview(&mut self, ui: &mut egui::Ui, avail: Rect) {
        self.canvas_pane(ui, avail, false)
    }

    pub(super) fn canvas_pane(&mut self, ui: &mut egui::Ui, avail: Rect, vert: bool) {
        let (cw, ch) = if vert { self.vertical_size().unwrap_or((1080.0, 1920.0)) } else { self.canvas_size() };
        let scale = (avail.width() / cw).min(avail.height() / ch).max(0.01);
        let size = Vec2::new(cw * scale, ch * scale);
        let rect = Rect::from_center_size(avail.center(), size);
        // Interact over the whole pane so handles that stick out past the
        // canvas (the rotation knob of an item at the top edge) still work.
        ui.allocate_rect(rect, Sense::hover());
        let resp = ui.interact(avail.intersect(ui.clip_rect()), ui.id().with(("canvas", vert)), Sense::click_and_drag());
        let painter = ui.painter_at(avail);

        painter.rect_filled(rect, 0, Color32::BLACK);
        self.note_preview_drawn(ui, rect, vert);
        let tex = if vert {
            self.window_vertical.map(|(_, id)| id).or_else(|| self.vertical_tex.as_ref().map(|t| t.id()))
        } else if self.studio_mode {
            self.studio_tex.as_ref().map(|t| t.id())
        } else {
            self.program_texture()
        };
        if !self.settings.ui.preview_enabled {
            self.preview_disabled_overlay(ui, rect);
        } else if let Some(tex) = tex {
            painter.image(tex, rect, Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), Color32::WHITE);
        } else {
            painter.text(rect.center(), Align2::CENTER_CENTER, "Starting…", egui::FontId::proportional(16.0), theme::muted());
        }
        painter.rect_stroke(rect, 0, Stroke::new(1.0, theme::border()), StrokeKind::Outside);

        let to_screen = |x: f32, y: f32| Pos2::new(rect.left() + x * scale, rect.top() + y * scale);
        let to_canvas = |p: Pos2| Pos2::new((p.x - rect.left()) / scale, (p.y - rect.top()) / scale);

        // Visible items, topmost first, for hit testing.
        let items: Vec<(u64, bool, (u32, u32), Transform)> = self
            .edit_scene()
            .items
            .iter()
            .rev()
            .filter_map(|i| {
                let ((w, h), _) = self.engine.source_info(i.id)?;
                if w == 0 {
                    return None;
                }
                let (t, visible) = self.layout_of(vert, i, (w, h));
                if !visible {
                    return None;
                }
                Some((i.id, i.locked, (w, h), t))
            })
            .collect();
        let hit = |cp: Pos2| items.iter().find(|i| i.3.contains(i.2 .0, i.2 .1, cp.x, cp.y));

        // Right-click: select what's under the pointer and show its menu
        // (as in OBS), followed by the preview options.
        if resp.secondary_clicked() {
            self.selected = resp.interact_pointer_pos().and_then(|p| hit(to_canvas(p))).map(|i| i.0);
        }
        // On the vertical canvas "Hide" means hidden there only.
        let target = self.selected.and_then(|id| {
            let it = self.edit_scene().items.iter().find(|i| i.id == id)?;
            let visible = if vert { self.layout_of(true, it, (0, 0)).1 } else { it.visible };
            Some((id, visible, it.locked, it.keep_running))
        });
        let mut menu_action = None;
        resp.context_menu(|ui| {
            if let Some((_, visible, locked, keep)) = target {
                menu_action = source_menu(ui, visible, locked, keep, None);
                ui.separator();
            }
            crate::docks::preview_menu(ui, &mut self.settings.ui);
        });
        if let (Some(a), Some((id, ..))) = (menu_action, target) {
            self.source_action(id, a, vert);
        }

        let handle_size = 10.0;
        let rot_arm = 26.0; // screen px from the top edge to the rotation knob
                            // Screen positions of the selected item's resize and rotate handles.
                            // Screen positions of the eight handles, the top-middle point and the
                            // rotation knob above it.
        let handles = |t: &Transform, src: (u32, u32)| -> ([Pos2; 8], Pos2, Pos2) {
            let pts = HANDLES.map(|(fx, fy)| {
                let (x, y) = t.point(src.0, src.1, fx, fy);
                to_screen(x, y)
            });
            let top_mid = pts[4];
            let (c, s) = t.rotation_cs();
            // "Up" in the box's frame is (0,-1) rotated: (s, -c).
            let knob = top_mid + Vec2::new(s, -c) * rot_arm;
            (pts, top_mid, knob)
        };
        let handle_at = |t: &Transform, src: (u32, u32), p: Pos2| -> Option<(f32, f32)> {
            let (pts, ..) = handles(t, src);
            HANDLES.iter().zip(pts).find(|(_, hp)| (p - *hp).length() <= handle_size).map(|(h, _)| *h)
        };
        let selected_item = self.selected.and_then(|id| items.iter().find(|i| i.0 == id)).copied();

        if resp.drag_started() {
            // Hit-test where the button went down, not where the pointer is
            // once egui has decided it's a drag (a few pixels later), so a
            // quick grab of a small handle still gets the handle.
            if let Some(p) = ui.input(|i| i.pointer.press_origin()).or(resp.interact_pointer_pos()) {
                let cp = to_canvas(p);
                let mut started = false;
                if let Some((id, locked, src, t)) = selected_item {
                    let (_, _, knob) = handles(&t, src);
                    if !locked && (p - knob).length() <= handle_size {
                        self.drag = Some(Drag { id, mode: DragMode::Rotate, start_pointer: cp, start: t, src_size: src, vert });
                        started = true;
                    } else if let Some(h) = handle_at(&t, src, p).filter(|_| !locked) {
                        self.drag = Some(Drag { id, mode: DragMode::Handle(h), start_pointer: cp, start: t, src_size: src, vert });
                        started = true;
                    }
                }
                if !started {
                    if let Some(it) = hit(cp) {
                        self.selected = Some(it.0);
                        if !it.1 {
                            self.drag = Some(Drag { id: it.0, mode: DragMode::Move, start_pointer: cp, start: it.3, src_size: it.2, vert });
                        }
                    }
                }
            }
        }
        if resp.clicked() {
            if let Some(p) = resp.interact_pointer_pos() {
                let on_knob = selected_item.is_some_and(|(_, _, src, t)| (p - handles(&t, src).2).length() <= handle_size);
                if !on_knob {
                    self.selected = hit(to_canvas(p)).map(|i| i.0);
                }
            }
        }
        if let (Some(drag), Some(p)) = (self.drag.as_ref().filter(|d| d.vert == vert), resp.interact_pointer_pos()) {
            let cp = to_canvas(p);
            let d = cp - drag.start_pointer;
            let (id, mode, start, src) = (drag.id, drag.mode, drag.start, drag.src_size);
            let (snap, shift) = ui.input(|i| (!i.modifiers.alt, i.modifiers.shift));
            self.set_layout(vert, id, src, |tf| {
                match mode {
                    DragMode::Move => {
                        // Snap the (rotated) box's bounds to the canvas edges
                        // and centre; hold Alt to disable.
                        let (bx0, by0, bx1, by1) = start.bounds(src.0, src.1);
                        let (bw, bh) = (bx1 - bx0, by1 - by0);
                        let mut nx = bx0 + d.x;
                        let mut ny = by0 + d.y;
                        if snap {
                            let tol = 12.0;
                            for target in [0.0, cw - bw, (cw - bw) / 2.0] {
                                if (nx - target).abs() < tol {
                                    nx = target;
                                }
                            }
                            for target in [0.0, ch - bh, (ch - bh) / 2.0] {
                                if (ny - target).abs() < tol {
                                    ny = target;
                                }
                            }
                        }
                        tf.x = (start.x + nx - bx0).round();
                        tf.y = (start.y + ny - by0).round();
                    }
                    DragMode::Handle(h) => {
                        // Corners keep the shape (Shift: free), edges stretch,
                        // Alt crops instead; the opposite side stays put.
                        let how = if !snap { ferrous_core::HandleDrag::Crop } else { ferrous_core::HandleDrag::Scale { free: shift } };
                        *tf = start.drag_handle(src.0, src.1, h, (d.x, d.y), how);
                    }
                    DragMode::Rotate => {
                        let (cx, cy) = start.center(src.0, src.1);
                        let a = (cp.y - cy).atan2(cp.x - cx).to_degrees() + 90.0;
                        let mut deg = a.rem_euclid(360.0);
                        if shift {
                            deg = (deg / 15.0).round() * 15.0;
                        } else if snap {
                            // Gentle detents at the right angles.
                            for r in [0.0, 90.0, 180.0, 270.0, 360.0] {
                                if (deg - r).abs() < 3.0 {
                                    deg = r;
                                }
                            }
                        }
                        tf.rotation = if deg >= 359.95 { 0.0 } else { (deg * 10.0).round() / 10.0 };
                    }
                }
            });
        }
        if resp.drag_stopped() && self.drag.as_ref().is_some_and(|d| d.vert == vert) {
            self.drag = None;
        }

        // Selection outline, resize handle and rotation knob.
        if let Some((t, src, locked)) = self.selected.and_then(|id| {
            self.edit_scene().items.iter().find(|i| i.id == id).and_then(|i| {
                let ((w, h), _) = self.engine.source_info(id)?;
                let (t, _) = self.layout_of(vert, i, (w, h));
                Some((t, (w, h), i.locked))
            })
        }) {
            let color = if locked { theme::muted() } else { theme::accent() };
            let k = t.corners(src.0, src.1).map(|(x, y)| to_screen(x, y));
            painter.add(egui::Shape::closed_line(k.to_vec(), Stroke::new(1.5, color)));
            if !locked {
                let (pts, top_mid, knob) = handles(&t, src);
                for hp in pts {
                    let r = Rect::from_center_size(hp, Vec2::splat(handle_size - 2.0));
                    painter.rect_filled(r, CornerRadius::same(2), color);
                    painter.rect_stroke(r, CornerRadius::same(2), Stroke::new(1.0, theme::bg()), StrokeKind::Outside);
                }
                let alt = ui.input(|i| i.modifiers.alt);
                let active = self.drag.as_ref().and_then(|d| if let DragMode::Handle(h) = d.mode { Some(h) } else { None });
                if let Some(h) = active.or_else(|| resp.hover_pos().and_then(|p| handle_at(&t, src, p))) {
                    ui.ctx().set_cursor_icon(handle_cursor(h, alt));
                }
                painter.line_segment([top_mid, knob], Stroke::new(1.0, color));
                let hot = resp.hover_pos().is_some_and(|p| (p - knob).length() <= handle_size)
                    || self.drag.as_ref().is_some_and(|d| matches!(d.mode, DragMode::Rotate));
                painter.circle_filled(knob, if hot { 6.5 } else { 5.0 }, color);
                painter.circle_stroke(knob, if hot { 6.5 } else { 5.0 }, Stroke::new(1.0, theme::bg()));
                if hot {
                    ui.ctx().set_cursor_icon(egui::CursorIcon::Alias);
                }
                if t.is_rotated() || self.drag.as_ref().is_some_and(|d| matches!(d.mode, DragMode::Rotate)) {
                    painter.text(knob + Vec2::new(10.0, -10.0), Align2::LEFT_BOTTOM, format!("{:.1}°", t.rotation), egui::FontId::proportional(11.0), color);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_live_preview_is_capped_at_30_without_overriding_a_lower_choice() {
        let mut ui = ferrous_core::UiSettings::default();
        assert_eq!(preview_rate(&ui, false), 0, "idle follows the canvas rate");
        assert_eq!(preview_rate(&ui, true), 30, "live halves an uncapped preview");
        ui.preview_max_fps = 15;
        assert_eq!(preview_rate(&ui, true), 15);
        ui.preview_max_fps = 60;
        assert_eq!(preview_rate(&ui, true), 30);
        ui.preview_30_while_live = false;
        assert_eq!(preview_rate(&ui, true), 60, "the user can keep a 60 fps preview while live");
    }
}
