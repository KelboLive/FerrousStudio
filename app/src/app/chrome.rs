use super::*;

impl FerrousApp {
    pub(super) fn tick(&mut self, ctx: &egui::Context) {
        // Vertical-only layouts close the main Preview; if the vertical canvas is turned off, bring
        // the main one back so there is always a picture.
        if self.vertical_size().is_none() && !self.layout.is_open(crate::layout::Dock::Preview) {
            self.layout.open(crate::layout::Dock::Preview);
        }
        self.sync_preview_config(ctx);
        self.persist_mixer_state();
        self.poll_starts();
        if let Some(outcome) = self.update_check.poll() {
            match outcome.result {
                Ok(Some(release)) => {
                    let text = format!("Ferrous Studio {} is available. You have {}.", release.version, crate::update::CURRENT);
                    self.toast_open(text, format!("Get {}", release.version), release.url);
                }
                Ok(None) if outcome.manual => {
                    self.toast(format!("Ferrous Studio {} is the latest version.", crate::update::CURRENT), false);
                }
                Ok(None) => {}
                Err(e) => {
                    log::warn!("update check failed: {e}");
                    if outcome.manual {
                        self.toast("Couldn't check for updates. Check your internet connection and try again.", true);
                    }
                }
            }
        }
        for ev in self.engine.drain_events() {
            match ev {
                EngineEvent::Info(m) => self.toast(m, false),
                EngineEvent::Error(m) => self.toast(m, true),
            }
        }
        // Auto "fit to screen" for new captures bigger than the canvas.
        let (cw, ch) = self.canvas_size();
        let pending: Vec<u64> = self.pending_fit.iter().copied().collect();
        for id in pending {
            if let Some(((w, h), _)) = self.engine.source_info(id) {
                if w > 0 && h > 0 {
                    if w as f32 > cw || h as f32 > ch {
                        if let Some(item) = self.item_mut(id) {
                            item.transform = Transform::fit_to(w, h, cw as u32, ch as u32);
                        }
                    }
                    self.pending_fit.remove(&id);
                }
            }
        }
        self.place_pending();
        for problem in self.hotkeys.sync(&self.settings.hotkeys) {
            self.toast(problem, true);
        }
        for action in self.hotkeys.poll() {
            self.perform(action);
        }
        self.tick_remote(ctx);
        // Resolve OBS-imported layouts once each source's size is known.
        let pending: Vec<u64> = self.scenes.scenes.iter().flat_map(|s| &s.items).filter(|i| i.pending_layout.is_some()).map(|i| i.id).collect();
        for id in pending {
            if let Some(((w, h), _)) = self.engine.source_info(id) {
                if w > 0 && h > 0 {
                    if let Some(item) = self.item_mut(id) {
                        let layout = item.pending_layout.take().unwrap();
                        item.transform = layout.resolve(&item.transform, w, h);
                    }
                }
            }
        }
        self.engine.set_scenes(&self.scenes);
        self.save_scenes_if_changed(false);

        // Previews are always opaque, where premultiplied == straight alpha,
        // so the cheaper constructor (no per-pixel conversion) is exact.
        // The compositor draws on this window's device: show its textures as they are.
        if let Some(rs) = &self.render_state {
            register_window_preview(rs, self.engine.window_preview(), &mut self.window_preview);
            register_window_preview(rs, self.engine.window_vertical_preview(), &mut self.window_vertical);
        }
        if let Some(p) = self.engine.preview() {
            if p.serial != self.preview_serial {
                self.preview_serial = p.serial;
                let img = ColorImage::from_rgba_premultiplied([p.width as usize, p.height as usize], &p.rgba);
                match &mut self.preview_tex {
                    Some(t) if t.size() == [p.width as usize, p.height as usize] => t.set(img, TextureOptions::LINEAR),
                    _ => self.preview_tex = Some(ctx.load_texture("preview", img, TextureOptions::LINEAR)),
                }
            }
        }
        if let Some(p) = self.engine.vertical_preview().filter(|_| self.vertical_size().is_some()) {
            if p.serial != self.vertical_serial {
                self.vertical_serial = p.serial;
                let img = ColorImage::from_rgba_premultiplied([p.width as usize, p.height as usize], &p.rgba);
                match &mut self.vertical_tex {
                    Some(t) if t.size() == [p.width as usize, p.height as usize] => t.set(img, TextureOptions::LINEAR),
                    _ => self.vertical_tex = Some(ctx.load_texture("vertical", img, TextureOptions::LINEAR)),
                }
            }
        }
        self.engine.set_studio_scene(self.studio_mode.then(|| self.edit_index()));
        self.engine.set_multiview(self.multiview_open);
        let thumbs = if self.multiview_open { self.engine.multiview_thumbs() } else { Vec::new() };
        self.multiview_tex.resize_with(thumbs.len(), || None);
        for (slot, thumb) in self.multiview_tex.iter_mut().zip(&thumbs) {
            let Some(p) = thumb else { continue };
            if slot.as_ref().is_some_and(|(serial, _)| *serial == p.serial) {
                continue;
            }
            let img = ColorImage::from_rgba_premultiplied([p.width as usize, p.height as usize], &p.rgba);
            match slot {
                Some((s, t)) if t.size() == [p.width as usize, p.height as usize] => {
                    t.set(img, TextureOptions::LINEAR);
                    *s = p.serial;
                }
                _ => *slot = Some((p.serial, ctx.load_texture("multiview", img, TextureOptions::LINEAR))),
            }
        }
        if let Some(p) = self.engine.studio_preview().filter(|_| self.studio_mode) {
            if p.serial != self.studio_serial {
                self.studio_serial = p.serial;
                let img = ColorImage::from_rgba_premultiplied([p.width as usize, p.height as usize], &p.rgba);
                match &mut self.studio_tex {
                    Some(t) if t.size() == [p.width as usize, p.height as usize] => t.set(img, TextureOptions::LINEAR),
                    _ => self.studio_tex = Some(ctx.load_texture("studio", img, TextureOptions::LINEAR)),
                }
            }
        }
        self.toasts.retain(|t| t.at.elapsed() < Duration::from_secs(t.seconds()));
        // New previews, hotkeys, remote commands and input all wake the UI
        // themselves, and docks that animate schedule their own repaints;
        // this slow tick only keeps clocks and status text current.
        ctx.request_repaint_after(Duration::from_millis(250));
        self.log_ui_rate(ctx);
    }

    /// Writes how fast the window is being redrawn to the log every 15 s (a diagnostic for GPU use).
    /// The window's size and position are restored from the last run. If that was saved while the
    /// window was minimised or squeezed (a remote-desktop session can do it), Ferrous came back as a
    /// 64x64 window in the corner every time: replace any size below the minimum with the default,
    /// centred on the monitor.
    pub(super) fn fix_tiny_window(&mut self, ctx: &egui::Context) {
        if self.window_checked {
            return;
        }
        let (inner, monitor, minimized) = ctx.input(|i| (i.viewport().inner_rect, i.viewport().monitor_size, i.viewport().minimized));
        let Some(r) = inner else { return };
        self.window_checked = true;
        if minimized == Some(true) || (r.width() >= 960.0 && r.height() >= 600.0) {
            return;
        }
        let size = egui::vec2(1440.0, 860.0);
        log::info!("window restored at {:.0}x{:.0}; resetting it to {:.0}x{:.0}", r.width(), r.height(), size.x, size.y);
        ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(size));
        if let Some(m) = monitor {
            let pos = ((m - size) / 2.0).max(egui::Vec2::ZERO);
            ctx.send_viewport_cmd(egui::ViewportCommand::OuterPosition(pos.to_pos2()));
        }
    }

    pub(super) fn log_ui_rate(&mut self, ctx: &egui::Context) {
        let now = Instant::now();
        let passes = ctx.cumulative_pass_nr();
        let (t0, p0) = *self.ui_rate.get_or_insert((now, passes));
        let dt = now.duration_since(t0).as_secs_f32();
        if dt >= 300.0 {
            let size = ctx.content_rect().size();
            log::info!(
                "UI redraws: {:.1}/s; window {:.0}x{:.0} points at {:.2}x; fonts atlas {:?}",
                (passes - p0) as f32 / dt,
                size.x,
                size.y,
                ctx.pixels_per_point(),
                ctx.fonts(|f| f.font_image_size())
            );
            self.ui_rate = Some((now, passes));
        }
    }

    // ------------------------------------------------------------- top bar

    pub(super) fn top_bar(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.add(egui::Image::new(&self.logo).fit_to_exact_size(egui::vec2(20.0, 20.0)));
            ui.label(RichText::new("Ferrous Studio").strong().color(theme::accent()));
            ui.add_space(12.0);
            ui.menu_button("File", |ui| {
                if ui.button("Open recordings folder").clicked() {
                    open_folder(&self.engine.settings().record.folder);
                    ui.close();
                }
                if ui.button("Open config folder").clicked() {
                    open_folder(&ferrous_core::paths::config_dir());
                    ui.close();
                }
                ui.separator();
                if ui.button("Exit").clicked() {
                    ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
                }
            });
            let simple = self.settings.ui.simple_mode;
            if !simple {
                ui.menu_button("Profile", |ui| self.library_menu(ui, ferrous_core::library::Kind::Profile));
                ui.menu_button("Scene Collection", |ui| self.library_menu(ui, ferrous_core::library::Kind::Collection));
            }
            if !simple {
                ui.menu_button("View", |ui| {
                    ui.label(RichText::new("Docks").strong());
                    if crate::docks::view_menu(ui, &mut self.layout, &mut self.settings.ui, &mut self.layout_name) {
                        self.dock_editor = Some(self.settings.ui.custom_docks.clone());
                    }
                    ui.separator();
                    ui.label(RichText::new("Monitoring windows").strong());
                    if ui
                        .checkbox(&mut self.projector_open, "Program projector")
                        .on_hover_text("A window with the live program. Drag it to another monitor and double-click it for full screen.")
                        .changed()
                    {
                        ui.close();
                    }
                    if ui
                        .checkbox(&mut self.multiview_open, "Multiview (all scenes)")
                        .on_hover_text("Every scene at once; click one to switch. Starts the sources of scenes that aren't live while it's open.")
                        .changed()
                    {
                        ui.close();
                    }
                });
            }
            ui.menu_button("Tools", |ui| {
                #[cfg(windows)]
                {
                    let dll = std::env::current_exe().ok().and_then(|e| e.parent().map(|d| d.join("ferrous_vcam.dll")));
                    let installed = ferrous_vcam::win::installed();
                    let label = if installed { "Reinstall Virtual Camera…" } else { "Install Virtual Camera…" };
                    if ui
                        .add_enabled(dll.as_ref().is_some_and(|d| d.exists()), egui::Button::new(label))
                        .on_hover_text("Registers Ferrous Studio's camera with Windows (asks for administrator rights once)")
                        .clicked()
                    {
                        if let Some(d) = &dll {
                            match ferrous_vcam::win::install(d) {
                                Ok(()) => self.toast("Virtual camera installed", false),
                                Err(e) => self.toast(format!("{e:#}"), true),
                            }
                        }
                        ui.close();
                    }
                    if installed && ui.button("Uninstall Virtual Camera…").clicked() {
                        if let Some(d) = &dll {
                            match ferrous_vcam::win::uninstall(d) {
                                Ok(()) => self.toast("Virtual camera removed", false),
                                Err(e) => self.toast(format!("{e:#}"), true),
                            }
                        }
                        ui.close();
                    }
                    ui.separator();
                }
                if !simple && ui.button("Setup & Benchmark…").clicked() {
                    self.setup = Some(crate::setup::Setup::new(&self.settings));
                    ui.close();
                }
                if ui.button("Auto-Configuration Wizard (quick, no benchmark)…").clicked() {
                    self.wizard = Some(crate::wizard::Wizard::new(&self.settings));
                    ui.close();
                }
            });
            ui.menu_button("Edit", |ui| {
                ui.add_enabled_ui(self.selected.is_some(), |ui| {
                    ui.menu_button("Transform", |ui| {
                        let mut act: Option<fn(&mut Transform)> = None;
                        if ui.button("Rotate 90° clockwise").clicked() {
                            act = Some(|t| t.rotation = (t.rotation + 90.0).rem_euclid(360.0));
                        }
                        if ui.button("Rotate 90° counter-clockwise").clicked() {
                            act = Some(|t| t.rotation = (t.rotation - 90.0).rem_euclid(360.0));
                        }
                        if ui.button("Rotate 180°").clicked() {
                            act = Some(|t| t.rotation = (t.rotation + 180.0).rem_euclid(360.0));
                        }
                        if widgets::tip(ui.button("Reset rotation"), "Reset rotation").clicked() {
                            act = Some(|t| t.rotation = 0.0);
                        }
                        ui.separator();
                        let fit = widgets::tip(ui.button("Fit to screen"), "Fit to screen").clicked();
                        let center = widgets::tip(ui.button("Center on screen"), "Center on screen").clicked();
                        if let Some(id) = self.selected {
                            let size = self.engine.source_info(id).map(|i| i.0).filter(|s| s.0 > 0);
                            let (cw, ch) = self.canvas_size();
                            if let Some(it) = self.item_mut(id).filter(|it| !it.locked) {
                                let t = &mut it.transform;
                                if let Some(f) = act {
                                    f(t);
                                }
                                if let Some((w, h)) = size {
                                    if fit {
                                        *t = fit_rotated(t, w, h, cw, ch);
                                    }
                                    if center {
                                        let (ow, oh) = t.output_size(w, h);
                                        t.x = ((cw - ow) / 2.0).round();
                                        t.y = ((ch - oh) / 2.0).round();
                                    }
                                }
                            }
                        }
                        if act.is_some() || fit || center {
                            ui.close();
                        }
                    });
                });
                ui.separator();
                if ui.button("Settings…").clicked() {
                    self.settings_win.open_with(&self.settings, &self.scenes);
                    ui.close();
                }
            });
            ui.menu_button("Help", |ui| {
                if ui.button("Search everything…   Ctrl+K").clicked() {
                    self.palette.toggle();
                    ui.close();
                }
                if ui.button("Quick tour").clicked() {
                    self.tour_step = 0;
                    self.settings.ui.tour_done = false;
                    ui.close();
                }
                if ui.button("Troubleshooting").clicked() {
                    self.troubleshooting = true;
                    ui.close();
                }
                if ui
                    .button("Save diagnostics…")
                    .on_hover_text("A zip with the log, settings (passwords and keys removed), monitors and encoder list, to attach to a bug report.")
                    .clicked()
                {
                    self.save_diagnostics();
                    ui.close();
                }
                ui.separator();
                if ui.button(format!("Check for updates…   (v{})", crate::update::CURRENT)).on_hover_text("Asks GitHub for the latest release.").clicked() {
                    self.update_check.check_now();
                    ui.close();
                }
            });
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                // Simple / Advanced, always one click away.
                let mut simple_now = self.settings.ui.simple_mode;
                ui.horizontal(|ui| {
                    if ui
                        .selectable_label(!simple_now, "Advanced")
                        .on_hover_text("Every panel and menu: studio mode, transitions, filters, stats, more.")
                        .clicked()
                    {
                        simple_now = false;
                    }
                    if ui.selectable_label(simple_now, "Simple").on_hover_text("Just scenes, sources, the preview, the mixer and the big buttons.").clicked() {
                        simple_now = true;
                    }
                });
                if simple_now != self.settings.ui.simple_mode {
                    self.set_simple_mode(simple_now);
                }
                let st = self.engine.status();
                if st.streaming.active || st.streaming.reconnecting {
                    let text = if st.streaming.reconnecting && !st.streaming.active {
                        "RECONNECTING".to_string()
                    } else {
                        format!("LIVE {}", fmt_duration(st.streaming.elapsed))
                    };
                    widgets::pill(ui, &text, theme::live());
                }
                if st.recording.active {
                    widgets::pill(ui, &format!("● REC {}", fmt_duration(st.recording.elapsed)), theme::rec());
                }
            });
        });
    }

    pub(super) fn status_bar(&mut self, ui: &mut egui::Ui) {
        let st = self.engine.status();
        ui.horizontal(|ui| {
            let small = |t: String| RichText::new(t).small().color(theme::muted());
            ui.label(small(st.renderer.clone()));
            ui.separator();
            ui.label(small(format!("{:.1} fps", st.fps)));
            ui.separator();
            if !self.settings.ui.simple_mode {
                ui.label(small(format!("render {:.1} ms", st.render_ms)));
                ui.separator();
                ui.label(small(format!("lagged {}", st.lagged_frames)));
            } else if st.lagged_frames > 0 {
                ui.label(RichText::new(format!("{} late frames", st.lagged_frames)).small().color(theme::warn()));
            }
            for (name, o) in [("stream", &st.streaming), ("rec", &st.recording)] {
                if o.active {
                    ui.separator();
                    let total = (o.frames_written + o.frames_skipped).max(1);
                    let pct = o.frames_skipped as f32 * 100.0 / total as f32;
                    let speed_color = if o.speed > 0.0 && o.speed < 0.97 { theme::warn() } else { theme::muted() };
                    ui.label(small(format!("{name}: {:.0} kb/s · skipped {} ({pct:.1}%)", o.bitrate_kbps, o.frames_skipped)));
                    ui.label(RichText::new(format!("{:.2}x", o.speed)).small().color(speed_color))
                        .on_hover_text("Encoder speed vs real time. Below 1.0x means the encoder is overloaded.");
                }
            }
        });
    }

    // ------------------------------------------------------- left: scenes
}
