//! Multiview window and its per-frame engine request.
//!
//! Split out of `app` (see `docs/APP-SPLIT-PLAN.md`); the bodies are unchanged.

// Child modules share the parent's imports and private helpers.
use super::*;

impl FerrousApp {
    /// The Multiview dock's one engine write per frame: request (or withdraw) the tile sheet from
    /// the shell's answers, and say whether this window draws it. Runs every pass, so closing the
    /// window withdraws the request even though [`Self::multiview_window`] returns early.
    pub(super) fn sync_multiview(&mut self, ctx: &egui::Context) {
        let dock_open = self.multiview_open && self.multiview_visible && !Self::window_hidden(ctx);
        let canvas = (
            self.settings.video.base_width,
            self.settings.video.base_height,
        );
        let present_sheet =
            self.render_state.is_some() && self.engine.window_multiview_sheet_supported();
        let tiles = self
            .scenes
            .scenes
            .iter()
            .map(|s| crate::docks::multiview::MultiviewTile::Scene(s.name.clone()))
            .collect();
        self.multiview_dock.set_tiles(tiles);
        self.multiview_dock
            .sync(&self.engine, dock_open, present_sheet, canvas);
        self.engine
            .set_multiview_sheet_displayed(dock_open && present_sheet);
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
            egui::ViewportBuilder::default()
                .with_title("Ferrous Studio Multiview")
                .with_inner_size([1000.0, 640.0])
                .with_min_inner_size([480.0, 320.0]),
            |root, _| {
                if root.ctx().input(|i| i.viewport().close_requested()) {
                    close = true;
                }
                // Its own viewport's state, for the carousel gate in `tick`: a window that is
                // minimised or covered draws no visible picture, so the engine is not asked for one.
                self.multiview_visible = !Self::window_hidden(root.ctx());
                egui::CentralPanel::default()
                    .frame(
                        egui::Frame::NONE
                            .fill(Color32::from_rgb(8, 8, 10))
                            .inner_margin(8.0),
                    )
                    .show_inside(root, |ui| {
                        let (cw, ch) = self.canvas_size();
                        // The one grid rule: fit the cells' aspect (the canvas's) to the window,
                        // charging for empty cells. Nine 16:9 cells give 3 x 3 here; nine 9:16
                        // cells give 5 x 2 rather than a narrow strip. The request uses this
                        // shape on the next frame, before the sheet is composed.
                        let area = ui.available_size();
                        let columns = crate::docks::multiview::fit_columns(
                            self.scenes.scenes.len(),
                            cw / ch.max(1.0),
                            area.x / area.y.max(1.0),
                        );
                        if self.multiview_dock.columns != columns {
                            self.multiview_dock.columns = columns;
                        }
                        let canvas = (cw as u32, ch as u32);
                        let present_sheet = self.render_state.is_some()
                            && self.engine.window_multiview_sheet_supported();
                        let dock_open = self.multiview_open
                            && self.multiview_visible
                            && !Self::window_hidden(ui.ctx());
                        let status = self.engine.multiview_status();
                        let sheet_live = self.window_multiview.is_some() && status.sheet.is_some();
                        if sheet_live {
                            // The live tile sheet replaces the carousel once the engine has
                            // published one; until then the carousel below is the honest picture.
                            let view = crate::docks::multiview::MultiviewView {
                                open: dock_open,
                                present_sheet,
                                programme: self.program_texture(),
                                sheet: self.window_multiview.map(|(_, texture)| {
                                    crate::docks::multiview::MultiviewSheetTexture {
                                        texture,
                                        size: status.sheet.unwrap_or((0, 0)),
                                    }
                                }),
                            };
                            crate::docks::multiview::multiview_dock(
                                ui,
                                &self.multiview_dock,
                                &self.engine,
                                canvas,
                                view,
                            );
                        } else {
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
                            let cell_w = ((ui.available_width() - gap * (cols as f32 - 1.0))
                                / cols as f32)
                                .max(60.0);
                            let cell = Vec2::new(cell_w, cell_w / aspect);
                            let live = self.scenes.current;
                            let preview = self.studio_mode.then_some(self.studio_scene);
                            egui::ScrollArea::vertical().show(ui, |ui| {
                                ui.spacing_mut().item_spacing = Vec2::splat(gap);
                                egui::Grid::new("multiview_grid")
                                    .spacing(Vec2::splat(gap))
                                    .show(ui, |ui| {
                                        for i in 0..n {
                                            let (rect, resp) =
                                                ui.allocate_exact_size(cell, Sense::click());
                                            let p = ui.painter();
                                            p.rect_filled(rect, 2.0, Color32::BLACK);
                                            if let Some(Some((_, tex))) = self.multiview_tex.get(i)
                                            {
                                                p.image(
                                                    tex.id(),
                                                    rect,
                                                    Rect::from_min_max(
                                                        Pos2::ZERO,
                                                        Pos2::new(1.0, 1.0),
                                                    ),
                                                    Color32::WHITE,
                                                );
                                            }
                                            let colour = if i == live {
                                                Some(theme::live())
                                            } else if preview == Some(i) {
                                                Some(theme::ok())
                                            } else {
                                                None
                                            };
                                            if let Some(c) = colour {
                                                p.rect_stroke(
                                                    rect,
                                                    2.0,
                                                    Stroke::new(3.0, c),
                                                    StrokeKind::Inside,
                                                );
                                            } else if resp.hovered() {
                                                p.rect_stroke(
                                                    rect,
                                                    2.0,
                                                    Stroke::new(2.0, theme::accent()),
                                                    StrokeKind::Inside,
                                                );
                                            }
                                            let label = p.layout_no_wrap(
                                                format!(
                                                    "{}  {}",
                                                    i + 1,
                                                    self.scenes.scenes[i].name
                                                ),
                                                egui::FontId::proportional(13.0),
                                                Color32::WHITE,
                                            );
                                            let tag = Rect::from_min_size(
                                                rect.min,
                                                label.size() + Vec2::new(12.0, 6.0),
                                            );
                                            p.rect_filled(tag, 2.0, Color32::from_black_alpha(170));
                                            p.galley(
                                                tag.min + Vec2::new(6.0, 3.0),
                                                label,
                                                Color32::WHITE,
                                            );
                                            if resp.clicked() {
                                                go = Some(i);
                                            }
                                            if (i + 1) % cols == 0 {
                                                ui.end_row();
                                            }
                                        }
                                    });
                            });
                        }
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
