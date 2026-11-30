use super::*;

impl FerrousApp {
    /// A separate window with the live program: put it on another monitor and
    /// double-click for full screen (Esc leaves full screen).
    pub(super) fn projector_window(&mut self, ctx: &egui::Context) {
        if !self.projector_open {
            return;
        }
        let mut close = false;
        ctx.show_viewport_immediate(
            egui::ViewportId::from_hash_of("ferrous-projector"),
            egui::ViewportBuilder::default().with_title("Ferrous Studio Projector").with_inner_size([960.0, 540.0]).with_min_inner_size([320.0, 180.0]),
            |root, _| {
                let ctx = root.ctx().clone();
                if ctx.input(|i| i.viewport().close_requested()) {
                    close = true;
                }
                let full = ctx.input(|i| i.viewport().fullscreen.unwrap_or(false));
                egui::CentralPanel::default().frame(egui::Frame::NONE.fill(Color32::BLACK)).show_inside(root, |ui| {
                    let (cw, ch) = self.canvas_size();
                    let avail = ui.max_rect();
                    let scale = (avail.width() / cw).min(avail.height() / ch).max(0.01);
                    let rect = Rect::from_center_size(avail.center(), Vec2::new(cw * scale, ch * scale));
                    // Ask the engine for a picture as big as this window shows it.
                    self.note_preview_drawn(ui, rect, false);
                    if let Some(id) = self.program_texture() {
                        ui.painter().image(id, rect, Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), Color32::WHITE);
                    }
                    let r = ui.interact(avail, egui::Id::new("projector_area"), Sense::click());
                    if r.double_clicked() {
                        ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(!full));
                    }
                    if full {
                        ctx.set_cursor_icon(egui::CursorIcon::None);
                    }
                });
                if full && ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(false));
                }
            },
        );
        if close {
            self.projector_open = false;
        }
    }

    /// Every scene as a small live picture; click one to switch to it. The
    /// program is outlined in red and, in studio mode, the preview in green.
    pub(super) fn multiview_window(&mut self, ctx: &egui::Context) {
        if !self.multiview_open {
            return;
        }
        let mut close = false;
        let mut go = None;
        ctx.show_viewport_immediate(
            egui::ViewportId::from_hash_of("ferrous-multiview"),
            egui::ViewportBuilder::default().with_title("Ferrous Studio Multiview").with_inner_size([1000.0, 640.0]).with_min_inner_size([480.0, 320.0]),
            |root, _| {
                if root.ctx().input(|i| i.viewport().close_requested()) {
                    close = true;
                }
                egui::CentralPanel::default().frame(egui::Frame::NONE.fill(Color32::from_rgb(8, 8, 10)).inner_margin(8.0)).show_inside(root, |ui| {
                    let (cw, ch) = self.canvas_size();
                    let aspect = cw / ch;
                    let n = self.scenes.scenes.len();
                    let cols = if n <= 4 {
                        2
                    } else if n <= 9 {
                        3
                    } else {
                        4
                    };
                    let gap = 8.0;
                    let cell_w = ((ui.available_width() - gap * (cols as f32 - 1.0)) / cols as f32).max(60.0);
                    let cell = Vec2::new(cell_w, cell_w / aspect);
                    let live = self.scenes.current;
                    let preview = self.studio_mode.then_some(self.studio_scene);
                    egui::ScrollArea::vertical().show(ui, |ui| {
                        ui.spacing_mut().item_spacing = Vec2::splat(gap);
                        egui::Grid::new("multiview_grid").spacing(Vec2::splat(gap)).show(ui, |ui| {
                            for i in 0..n {
                                let (rect, resp) = ui.allocate_exact_size(cell, Sense::click());
                                let p = ui.painter();
                                p.rect_filled(rect, 2.0, Color32::BLACK);
                                if let Some(Some((_, tex))) = self.multiview_tex.get(i) {
                                    p.image(tex.id(), rect, Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), Color32::WHITE);
                                }
                                let colour = if i == live {
                                    Some(theme::live())
                                } else if preview == Some(i) {
                                    Some(theme::ok())
                                } else {
                                    None
                                };
                                if let Some(c) = colour {
                                    p.rect_stroke(rect, 2.0, Stroke::new(3.0, c), StrokeKind::Inside);
                                } else if resp.hovered() {
                                    p.rect_stroke(rect, 2.0, Stroke::new(2.0, theme::accent()), StrokeKind::Inside);
                                }
                                let label =
                                    p.layout_no_wrap(format!("{}  {}", i + 1, self.scenes.scenes[i].name), egui::FontId::proportional(13.0), Color32::WHITE);
                                let tag = Rect::from_min_size(rect.min, label.size() + Vec2::new(12.0, 6.0));
                                p.rect_filled(tag, 2.0, Color32::from_black_alpha(170));
                                p.galley(tag.min + Vec2::new(6.0, 3.0), label, Color32::WHITE);
                                if resp.clicked() {
                                    go = Some(i);
                                }
                                if (i + 1) % cols == 0 {
                                    ui.end_row();
                                }
                            }
                        });
                    });
                });
            },
        );
        if close {
            self.multiview_open = false;
        }
        if let Some(i) = go {
            if self.studio_mode {
                self.studio_scene = i;
            } else {
                self.scenes.current = i;
            }
            self.selected = None;
        }
    }
}
