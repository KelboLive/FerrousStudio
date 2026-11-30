use super::*;

impl FerrousApp {
    /// Every card is a dock: drag a tab to snap it beside, above, below or
    /// into another dock, or out of the window to float it.
    pub(super) fn dock_area(&mut self, ui: &mut egui::Ui) {
        let style = crate::layout::style(ui.style().as_ref());
        let locked = self.settings.ui.lock_layout || self.settings.ui.simple_mode;
        let mates = self.layout.mates();
        let mut tree = std::mem::replace(&mut self.layout.tree, egui_stack::DockState::new(Vec::new()));
        // A tile holding one dock shows no tab bar, just a small title in its corner (the strip it
        // sits in is the drag handle); a tile holding several keeps its tabs to switch between.
        let mut solo = std::collections::HashSet::new();
        for (_, leaf) in tree.iter_leaves_mut() {
            let one = leaf.tabs.len() == 1;
            leaf.tab_bar_hidden = one;
            if one {
                solo.insert(leaf.tabs[0]);
            }
        }
        let mut viewer = DockViewer { app: self, mates, closed: Vec::new(), locked, solo, close: Vec::new() };
        egui_stack::DockArea::new(&mut tree)
            .id(egui::Id::new("ember_docks"))
            .style(style)
            .hidable_tab_bars(true)
            .tab_context_menus(false)
            .draggable_tabs(!locked)
            .show_close_buttons(!locked)
            .show_leaf_close_all_buttons(false)
            .show_leaf_collapse_buttons(false)
            .show_window_collapse_buttons(false)
            .show_inside(ui, &mut viewer);
        let closed = std::mem::take(&mut viewer.closed);
        let close = std::mem::take(&mut viewer.close);
        self.layout.tree = tree;
        for (d, mate) in closed {
            if let Some(m) = mate {
                self.layout.set_anchor(d, m);
            }
        }
        // Closed from a corner title's ✕ (tiles without a tab bar).
        for d in close {
            self.layout.close(d);
        }
        self.layout.ensure_preview();
        self.layout.store(&mut self.settings.ui);
    }

    /// A custom browser dock. On Windows the live page (a WebView2 child
    /// window) is placed over this rect after the frame is drawn; what's
    /// painted here shows while it loads, or while something covers it.
    pub(super) fn custom_dock(&mut self, ui: &mut egui::Ui, id: u32) {
        let rect = ui.available_rect_before_wrap();
        ui.allocate_rect(rect, egui::Sense::hover());
        ui.painter().rect_filled(rect, 0.0, theme::bg());
        let Some(cfg) = self.settings.ui.custom_docks.iter().find(|c| c.id == id).cloned() else {
            ui.put(rect, egui::Label::new(RichText::new("This dock was removed.").color(theme::muted())));
            return;
        };
        let url = crate::webdock::normalize_url(&cfg.url);
        let error = self.webdocks.error(id).map(str::to_string);
        ui.scope_builder(egui::UiBuilder::new().max_rect(rect.shrink(12.0)), |ui| {
            ui.vertical_centered(|ui| {
                ui.add_space((rect.height() / 2.0 - 50.0).max(0.0));
                if url.is_empty() {
                    ui.label(RichText::new("No address set").strong());
                    ui.label(RichText::new("View → Docks → Custom Browser Docks…").small().color(theme::muted()));
                    return;
                }
                match &error {
                    Some(e) => {
                        ui.label(RichText::new(e).small().color(theme::warn()));
                    }
                    None if cfg!(windows) => {
                        ui.label(RichText::new("Loading…").color(theme::muted()));
                    }
                    None => {
                        ui.label(RichText::new("Live pages in docks need Windows (WebView2).").small().color(theme::muted()));
                    }
                }
                ui.label(RichText::new(&url).small().monospace().color(theme::muted()));
                if (error.is_some() || cfg!(not(windows))) && ui.button("Open in browser").clicked() {
                    crate::webdock::open_external(&url);
                }
            });
        });
        self.web_frames.push(crate::webdock::WebFrame { id, url, rect: rect.intersect(ui.clip_rect()), layer: ui.layer_id() });
    }

    /// View → Docks → Custom Browser Docks…: add, rename, re-point or
    /// remove docks that show a web page.
    pub(super) fn custom_docks_window(&mut self, ctx: &egui::Context) {
        let Some(draft) = self.dock_editor.as_mut() else { return };
        let mut open = true;
        let (mut apply, mut cancel) = (false, false);
        egui::Window::new("Custom Browser Docks").open(&mut open).collapsible(false).show(ctx, |ui| {
            ui.set_min_width(600.0);
            ui.label(
                RichText::new("Each one becomes a dock you can snap anywhere, like the built-in ones. Sign-ins (e.g. to chat) are remembered.")
                    .small()
                    .color(theme::muted()),
            );
            ui.add_space(6.0);
            let mut remove = None;
            egui::Grid::new("custom_docks").num_columns(3).spacing([8.0, 6.0]).show(ui, |ui| {
                if !draft.is_empty() {
                    ui.label(RichText::new("Dock name").small().strong());
                    ui.label(RichText::new("URL").small().strong());
                    ui.end_row();
                }
                for (i, d) in draft.iter_mut().enumerate() {
                    ui.add_sized([150.0, 24.0], egui::TextEdit::singleline(&mut d.name));
                    ui.add_sized([390.0, 24.0], egui::TextEdit::singleline(&mut d.url).hint_text("https://…"));
                    if ui.small_button("🗑").on_hover_text("Remove this dock").clicked() {
                        remove = Some(i);
                    }
                    ui.end_row();
                }
            });
            if let Some(i) = remove {
                draft.remove(i);
            }
            if draft.is_empty() {
                ui.label(RichText::new("No custom docks yet.").small().color(theme::muted()));
            }
            ui.add_space(4.0);
            let next_id = draft.iter().map(|d| d.id).chain(self.settings.ui.custom_docks.iter().map(|d| d.id)).max().unwrap_or(0) + 1;
            ui.horizontal(|ui| {
                if ui.button("+ Add dock").clicked() {
                    draft.push(ferrous_core::CustomDock { id: next_id, name: format!("Dock {}", draft.len() + 1), url: String::new() });
                }
                ui.menu_button("+ Common…", |ui| {
                    for (name, url, tip) in [
                        ("Twitch Chat", "https://www.twitch.tv/popout/CHANNEL/chat?darkpopout", "Replace CHANNEL with your channel name"),
                        (
                            "Twitch Activity Feed",
                            "https://dashboard.twitch.tv/popout/u/CHANNEL/stream-manager/activity-feed",
                            "Replace CHANNEL with your channel name",
                        ),
                        ("YouTube Live Chat", "https://www.youtube.com/live_chat?is_popout=1&v=VIDEO_ID", "Replace VIDEO_ID with your stream's video id"),
                    ] {
                        if ui.button(name).on_hover_text(tip).clicked() {
                            draft.push(ferrous_core::CustomDock { id: next_id, name: name.into(), url: url.into() });
                            ui.close();
                        }
                    }
                });
            });
            ui.label(
                RichText::new("StreamElements, Streamlabs and other services give you a dock or popout URL in their dashboards.").small().color(theme::muted()),
            );
            ui.separator();
            ui.horizontal(|ui| {
                apply = ui.button("Apply").clicked();
                cancel = ui.button("Cancel").clicked();
            });
        });
        if apply {
            let mut new = self.dock_editor.take().unwrap_or_default();
            for d in &mut new {
                d.name = d.name.trim().to_string();
                if d.name.is_empty() {
                    d.name = format!("Dock {}", d.id);
                }
                d.url = crate::webdock::normalize_url(&d.url);
            }
            let old: Vec<u32> = self.settings.ui.custom_docks.iter().map(|d| d.id).collect();
            for id in old.iter().filter(|id| !new.iter().any(|d| d.id == **id)) {
                self.layout.close(crate::layout::Dock::Custom(*id));
            }
            for d in new.iter().filter(|d| !old.contains(&d.id)) {
                self.layout.open(crate::layout::Dock::Custom(d.id));
            }
            self.settings.ui.custom_docks = new;
            let _ = self.library.save_profile(&self.active.profile, &self.settings);
        } else if cancel || !open {
            self.dock_editor = None;
        }
    }

    pub(super) fn canvas_dock(&mut self, ui: &mut egui::Ui, d: crate::layout::Dock) {
        match d {
            crate::layout::Dock::Vertical => {
                let full = ui.available_rect_before_wrap().shrink(4.0);
                let Some((vw, vh)) = self.vertical_size() else {
                    ui.vertical_centered(|ui| {
                        ui.add_space(full.height() / 2.0 - 30.0);
                        ui.label(RichText::new("Vertical canvas is off").strong());
                        ui.label(RichText::new("A 9:16 canvas for TikTok, Shorts and Reels, alongside the main one.").small().color(theme::muted()));
                        ui.add_space(8.0);
                        if ui.button("Turn on 1080×1920").clicked() {
                            let mut s = self.settings.clone();
                            s.video.vertical = Some((1080, 1920));
                            match self.engine.apply_settings(s.clone()) {
                                Ok(()) => {
                                    self.settings = s;
                                    let _ = self.library.save_profile(&self.active.profile, &self.settings);
                                }
                                Err(e) => self.toast(e.to_string(), true),
                            }
                        }
                    });
                    return;
                };
                let scale = (full.width() / vw).min(full.height() / vh).max(0.01);
                let rect = Rect::from_center_size(full.center(), Vec2::new(vw * scale, vh * scale));
                ui.allocate_rect(full, egui::Sense::hover());
                self.canvas_pane(ui, rect, true);
            }
            _ => self.central(ui),
        }
    }

    pub(super) fn central(&mut self, ui: &mut egui::Ui) {
        let full = ui.available_rect_before_wrap().shrink(4.0);
        if !self.studio_mode {
            self.preview(ui, full);
            if self.edit_scene().items.is_empty() && self.settings.ui.preview_enabled {
                let p = ui.painter_at(full);
                p.text(full.center() - Vec2::new(0.0, 12.0), Align2::CENTER_CENTER, "This scene is empty", egui::FontId::proportional(22.0), theme::text());
                p.text(
                    full.center() + Vec2::new(0.0, 18.0),
                    Align2::CENTER_CENTER,
                    "Add your screen, a game or a camera from the Sources panel",
                    egui::FontId::proportional(14.0),
                    theme::muted(),
                );
            }
            return;
        }
        // Studio mode: editable Preview | transition controls | live Program.
        let mid_w = 150.0;
        let half = (full.width() - mid_w) / 2.0;
        let left = Rect::from_min_size(full.min + Vec2::new(0.0, 22.0), Vec2::new(half, full.height() - 22.0));
        let mid = Rect::from_min_size(full.min + Vec2::new(half, 0.0), Vec2::new(mid_w, full.height()));
        let right = Rect::from_min_size(full.min + Vec2::new(half + mid_w, 22.0), Vec2::new(half, full.height() - 22.0));
        let p = ui.painter();
        p.text(left.center_top() - Vec2::new(0.0, 12.0), Align2::CENTER_CENTER, "PREVIEW", egui::FontId::proportional(12.0), theme::muted());
        p.text(right.center_top() - Vec2::new(0.0, 12.0), Align2::CENTER_CENTER, "PROGRAM", egui::FontId::proportional(12.0), theme::live());
        self.preview(ui, left);
        self.program_view(ui, right);
        ui.scope_builder(egui::UiBuilder::new().max_rect(mid.shrink2(Vec2::new(10.0, 0.0))), |ui| {
            ui.add_space(full.height() / 2.0 - 70.0);
            let t = &mut self.scenes.transition;
            if ui
                .add_sized([ui.available_width(), 34.0], egui::Button::new(RichText::new("Transition ▶").strong()).fill(theme::accent().linear_multiply(0.5)))
                .on_hover_text("Sends the preview scene to the live output using the chosen transition.")
                .clicked()
            {
                self.scenes.current = self.studio_scene.min(self.scenes.scenes.len() - 1);
            }
            ui.add_space(6.0);
            transition_editor(ui, "tkind", t);
        });
    }

    pub(super) fn program_view(&mut self, ui: &mut egui::Ui, avail: Rect) {
        let (cw, ch) = self.canvas_size();
        let scale = (avail.width() / cw).min(avail.height() / ch).max(0.01);
        let rect = Rect::from_center_size(avail.center(), Vec2::new(cw * scale, ch * scale));
        let painter = ui.painter_at(rect.expand(4.0));
        painter.rect_filled(rect, 0, Color32::BLACK);
        self.note_preview_drawn(ui, rect, false);
        if !self.settings.ui.preview_enabled {
            self.preview_disabled_overlay(ui, rect);
        } else if let Some(id) = self.program_texture() {
            painter.image(id, rect, Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), Color32::WHITE);
        }
        painter.rect_stroke(rect, 0, Stroke::new(1.5, theme::live()), StrokeKind::Outside);
    }

    /// Remembers how many pixels wide a preview was drawn this frame, so the
    /// engine renders it at exactly that size (and only while it's shown).
    pub(super) fn note_preview_drawn(&mut self, ui: &egui::Ui, rect: Rect, vert: bool) {
        let px = (rect.width() * ui.ctx().pixels_per_point()).round() as u32;
        let slot = if vert { &mut self.preview_px.1 } else { &mut self.preview_px.0 };
        *slot = (*slot).max(px.max(1));
        // It just became visible: apply that next frame rather than waiting
        // for the slow UI tick, since no preview frames are coming to wake us.
        if self.preview_sent.is_some_and(|c| !c.enabled) && self.settings.ui.preview_enabled {
            ui.ctx().request_repaint();
        }
    }

    pub(super) fn preview_disabled_overlay(&mut self, ui: &mut egui::Ui, rect: Rect) {
        let painter = ui.painter_at(rect);
        painter.text(rect.center() - Vec2::new(0.0, 14.0), Align2::CENTER_CENTER, "Preview disabled", egui::FontId::proportional(16.0), theme::muted());
        let b = Rect::from_center_size(rect.center() + Vec2::new(0.0, 16.0), Vec2::new(130.0, 26.0));
        if ui.put(b, egui::Button::new("Enable preview")).clicked() {
            self.settings.ui.preview_enabled = true;
        }
    }
}
