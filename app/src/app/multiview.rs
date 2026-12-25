//! Multiview window and its per-frame engine request.
//!
//! Split out of `app` (see `docs/archive/APP-SPLIT-PLAN.md`); the bodies are unchanged.

// Child modules share the parent's imports and private helpers.
use super::*;
use crate::icons::{self, Icon};
use crate::kit;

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
        let mut full = false;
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
                    .frame(egui::Frame::NONE.fill(theme::bg()).inner_margin(12.0))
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
                        let _ = (canvas, status);
                        let view = crate::docks::multiview::MultiviewView {
                            open: dock_open,
                            present_sheet,
                            programme: self.program_texture(),
                            sheet: self.window_multiview.map(|(_, texture)| {
                                crate::docks::multiview::MultiviewSheetTexture {
                                    texture,
                                    size: self.engine.multiview_status().sheet.unwrap_or((0, 0)),
                                }
                            }),
                        };
                        let live = crate::docks::multiview::live_pictures(&self.engine, &view);
                        (go, full) = self.multiview_grid(ui, cw / ch.max(1.0), live);
                    });
                if full {
                    let on = root
                        .ctx()
                        .input(|i| i.viewport().fullscreen.unwrap_or(false));
                    root.ctx()
                        .send_viewport_cmd(egui::ViewportCommand::Fullscreen(!on));
                }
                if root.ctx().input(|i| i.key_pressed(egui::Key::Escape)) {
                    root.ctx()
                        .send_viewport_cmd(egui::ViewportCommand::Fullscreen(false));
                }
            },
        );
        if close {
            self.multiview_open = false;
        }
        if let Some((i, air)) = go {
            if self.studio_mode && !air {
                self.studio_scene = i;
            } else {
                self.scenes.current = i;
            }
            self.selected = None;
        }
    }

    /// Every scene as a picture: in studio mode the next and the live one large on top, then all of
    /// them. Returns the scene that was picked (and whether to go live with it), and whether the
    /// full-screen button was pressed.
    fn multiview_grid(
        &self,
        ui: &mut egui::Ui,
        aspect: f32,
        live: Option<(egui::TextureId, Vec<(usize, Rect)>)>,
    ) -> (Option<(usize, bool)>, bool) {
        let whole = ui.available_rect_before_wrap();
        let foot = 48.0;
        let area = whole.with_max_y(whole.bottom() - foot);
        let gap = 10.0;
        let n = self.scenes.scenes.len();
        let mut picked = None;
        let every = Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0));
        let picture = |i: usize| -> Option<(egui::TextureId, Rect)> {
            if i == self.scenes.current {
                if let Some(t) = self.program_texture() {
                    return Some((t, every));
                }
            }
            if let Some((t, cells)) = &live {
                if let Some((_, uv)) = cells.iter().find(|c| c.0 == i) {
                    return Some((*t, *uv));
                }
            }
            let own = self.multiview_tex.get(i)?.as_ref()?;
            Some((own.1.id(), every))
        };
        let next = self.studio_mode.then_some(self.studio_scene);
        let mut cell = |ui: &mut egui::Ui, rect: Rect, i: usize, big: Option<&str>| {
            let id = ui.id().with(("multiview", i, big.is_some()));
            let resp = ui.interact(rect, id, Sense::click());
            let radius = theme::radius_control();
            let p = ui.painter_at(rect.expand(3.0));
            p.rect_filled(rect, radius, theme::card_fill());
            if let Some((t, uv)) = picture(i) {
                p.add(
                    egui::epaint::RectShape::filled(rect, radius, Color32::WHITE)
                        .with_texture(t, uv),
                );
            } else {
                let c =
                    Rect::from_center_size(rect.center() - Vec2::new(0.0, 8.0), Vec2::splat(26.0));
                icons::paint(&p, c, Icon::Scene, theme::faint());
            }
            let name = &self.scenes.scenes[i].name;
            let size = if big.is_some() { 15.0 } else { 13.0 };
            let h = size * 2.0;
            let strip = rect.with_min_y(rect.bottom() - h);
            let low = egui::CornerRadius {
                nw: 0,
                ne: 0,
                sw: radius as u8,
                se: radius as u8,
            };
            p.rect_filled(strip, low, Color32::from_black_alpha(165));
            let text = big.map_or_else(|| name.clone(), |w| format!("{w}: {name}"));
            let mut job = egui::text::LayoutJob::simple_singleline(
                text,
                theme::font_display(size),
                Color32::WHITE,
            );
            job.wrap = egui::text::TextWrapping::truncate_at_width(rect.width() - 16.0);
            let g = p.layout_job(job);
            p.galley(strip.center() - g.size() / 2.0, g, Color32::WHITE);
            let edge = if i == self.scenes.current && big != Some("Next") {
                Some(Stroke::new(3.0, theme::live()))
            } else if next == Some(i) {
                Some(Stroke::new(3.0, theme::ok()))
            } else if resp.hovered() || resp.has_focus() {
                Some(Stroke::new(2.0, theme::accent()))
            } else {
                None
            };
            if let Some(edge) = edge {
                p.rect_stroke(rect, radius, edge, StrokeKind::Inside);
            }
            let on = i == self.scenes.current;
            resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, on, name));
            if resp.double_clicked() {
                picked = Some((i, true));
            } else if resp.clicked() && big.is_none() {
                picked = Some((i, false));
            }
            resp.on_hover_cursor(egui::CursorIcon::PointingHand);
        };
        let mut rest = area;
        if let Some(next) = next.filter(|i| *i < n && area.height() > 380.0) {
            let w = ((area.width() - gap) / 2.0).min(area.height() * 0.52 * aspect);
            let size = Vec2::new(w, w / aspect);
            let left = area.center().x - w - gap / 2.0;
            cell(
                ui,
                Rect::from_min_size(egui::pos2(left, area.top()), size),
                next,
                Some("Next"),
            );
            cell(
                ui,
                Rect::from_min_size(egui::pos2(left + w + gap, area.top()), size),
                self.scenes.current,
                Some("Live"),
            );
            rest.min.y += size.y + gap + 4.0;
        }
        // The columns that make the pictures largest.
        let best = (1..=n.max(1))
            .map(|cols| {
                let rows = n.div_ceil(cols).max(1) as f32;
                let w = (rest.width() - gap * (cols as f32 - 1.0)) / cols as f32;
                let h = (rest.height() - gap * (rows - 1.0)) / rows;
                (cols, w.min(h * aspect))
            })
            .max_by(|a, b| a.1.total_cmp(&b.1));
        if let Some((cols, w)) = best.filter(|b| b.1 > 20.0) {
            let size = Vec2::new(w, w / aspect);
            let rows = n.div_ceil(cols).max(1) as f32;
            let left = rest.center().x - (w * cols as f32 + gap * (cols as f32 - 1.0)) / 2.0;
            let used = size.y * rows + gap * (rows - 1.0);
            let top = rest.top() + ((rest.height() - used) / 2.0).max(0.0);
            for i in 0..n {
                let at = Vec2::new(
                    (i % cols) as f32 * (w + gap),
                    (i / cols) as f32 * (size.y + gap),
                );
                cell(
                    ui,
                    Rect::from_min_size(egui::pos2(left, top) + at, size),
                    i,
                    None,
                );
            }
        }
        let bar = Rect::from_min_max(egui::pos2(whole.left(), area.bottom() + 8.0), whole.max);
        let mut end = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(bar)
                .layout(Layout::right_to_left(Align::Center)),
        );
        let on = ui.ctx().input(|i| i.viewport().fullscreen.unwrap_or(false));
        let words = if on {
            "Leave full screen"
        } else {
            "Full screen"
        };
        let full = kit::button(&mut end, Some(Icon::Fit), words).clicked();
        let text = if self.studio_mode {
            "Click a scene to line it up, double-click to go live with it."
        } else {
            "Click a scene to switch to it."
        };
        let room = end.min_rect().left() - bar.left() - 12.0;
        kit::one_line(
            ui.painter(),
            egui::pos2(bar.left() + 2.0, bar.center().y),
            text,
            theme::font_ui(theme::TYPE_BODY),
            theme::muted(),
            room,
        );
        ui.allocate_rect(whole, Sense::hover());
        (picked, full)
    }
}
