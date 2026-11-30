use super::*;

impl FerrousApp {
    #[allow(deprecated)]
    pub(super) fn library_menu(&mut self, ui: &mut egui::Ui, kind: ferrous_core::library::Kind) {
        use ferrous_core::library::Kind;
        let (names, current) = match kind {
            Kind::Profile => (self.library.profiles(), self.active.profile.clone()),
            Kind::Collection => (self.library.collections(), self.active.collection.clone()),
        };
        for n in &names {
            if ui.selectable_label(*n == current, n).clicked() && *n != current {
                self.switch_library(kind, n.clone());
                ui.close();
            }
        }
        ui.separator();
        if ui.button("New").clicked() {
            let name = self.library.unique_name(kind, if kind == Kind::Profile { "Profile" } else { "Scenes" });
            match kind {
                Kind::Profile => {
                    let _ = self.library.save_profile(&name, &Settings::default());
                }
                Kind::Collection => {
                    let _ = self.library.save_collection(&name, &SceneCollection::default());
                }
            }
            self.switch_library(kind, name);
            ui.close();
        }
        if widgets::tip(ui.button("Duplicate"), "Duplicate").clicked() {
            let name = self.library.unique_name(kind, &format!("{current} copy"));
            match kind {
                Kind::Profile => {
                    let _ = self.library.save_profile(&name, &self.settings);
                }
                Kind::Collection => {
                    let _ = self.library.save_collection(&name, &self.scenes);
                }
            }
            self.switch_library(kind, name);
            ui.close();
        }
        ui.menu_button("Rename", |ui| {
            let id = egui::Id::new(("rename_lib", kind == Kind::Profile));
            let mut buf = ui.data_mut(|d| d.get_temp::<String>(id)).unwrap_or_else(|| current.clone());
            let r = ui.text_edit_singleline(&mut buf);
            ui.data_mut(|d| d.insert_temp(id, buf.clone()));
            if (r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter))) || widgets::tip(ui.button("Rename"), "Rename").clicked() {
                self.save_scenes_if_changed(true);
                match self.library.rename(kind, &current, &buf) {
                    Ok(new) => {
                        match kind {
                            Kind::Profile => self.active.profile = new,
                            Kind::Collection => self.active.collection = new,
                        }
                        let _ = self.library.set_active(&self.active);
                    }
                    Err(e) => self.toast(format!("Rename failed: {e}"), true),
                }
                ui.data_mut(|d| d.remove::<String>(id));
                ui.close();
            }
        });
        if ui.add_enabled(names.len() > 1, egui::Button::new("Remove")).clicked() {
            if let Err(e) = self.library.remove(kind, &current) {
                self.toast(e.to_string(), true);
            } else {
                let next = names.iter().find(|n| **n != current).cloned().unwrap_or_default();
                self.switch_library_unsaved(kind, next);
            }
            ui.close();
        }
        if kind == Kind::Collection {
            ui.separator();
            if ui.button("Import from OBS Studio…").clicked() {
                let mut dlg = rfd::FileDialog::new().add_filter("OBS scene collection", &["json"]);
                if let Some(d) = ferrous_core::import_obs::obs_collections_dir() {
                    dlg = dlg.set_directory(d);
                }
                if let Some(path) = dlg.pick_file() {
                    match ferrous_core::import_obs::import_file(&path) {
                        Ok((coll, report)) => {
                            let stem = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or("Imported".into());
                            let name = self.library.unique_name(Kind::Collection, &format!("{stem} (from OBS)"));
                            let _ = self.library.save_collection(&name, &coll);
                            self.switch_library(Kind::Collection, name.clone());
                            self.import_report = Some((name, report));
                        }
                        Err(e) => self.toast(format!("Import failed: {e}"), true),
                    }
                }
                ui.close();
            }
        }
    }

    pub(super) fn switch_library(&mut self, kind: ferrous_core::library::Kind, name: String) {
        // Save the one we're leaving first.
        match kind {
            ferrous_core::library::Kind::Profile => {
                let _ = self.library.save_profile(&self.active.profile, &self.settings);
            }
            ferrous_core::library::Kind::Collection => self.save_scenes_if_changed(true),
        }
        self.switch_library_unsaved(kind, name);
    }

    pub(super) fn switch_library_unsaved(&mut self, kind: ferrous_core::library::Kind, name: String) {
        match kind {
            ferrous_core::library::Kind::Profile => {
                let s = self.library.load_profile(&name);
                match self.engine.apply_settings(s.clone()) {
                    Ok(()) => {
                        self.settings = s;
                        self.layout = crate::layout::Layout::load_migrated(&mut self.settings.ui);
                        self.active.profile = name;
                    }
                    Err(e) => {
                        self.toast(format!("Can't switch profile now: {e}"), true);
                        return;
                    }
                }
            }
            ferrous_core::library::Kind::Collection => {
                self.scenes = self.library.load_collection(&name);
                self.saved_scenes = self.scenes.clone();
                self.history.reset(&self.scenes);
                self.active.collection = name;
                self.selected = None;
                self.studio_scene = self.scenes.current;
            }
        }
        let _ = self.library.set_active(&self.active);
    }

    /// Asks for per-session server URLs and keys (e.g. TikTok LIVE) before going live.
    pub(super) fn session_prompt_window(&mut self, ctx: &egui::Context) {
        let Some(entries) = &mut self.session_prompt else { return };
        let mut go = false;
        let mut cancel = false;
        egui::Window::new("Go live").collapsible(false).anchor(Align2::CENTER_CENTER, [0.0, 0.0]).default_width(460.0).show(ctx, |ui| {
            ui.label("These destinations issue a new server URL and stream key for every LIVE session. Paste this session's details (they aren't saved).");
            ui.label(
                RichText::new("TikTok: open LIVE Studio or LIVE Center on tiktok.com, set up your LIVE, then copy the Server URL and Stream Key.")
                    .small()
                    .color(theme::muted()),
            );
            for (name, server, key) in entries.iter_mut() {
                ui.add_space(6.0);
                ui.label(RichText::new(name.as_str()).strong());
                ui.add(egui::TextEdit::singleline(server).hint_text("Server URL (rtmp://…)").desired_width(f32::INFINITY));
                ui.add(egui::TextEdit::singleline(key).hint_text("Stream key").password(true).desired_width(f32::INFINITY));
            }
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                let ready = entries.iter().all(|(_, s, k)| !s.trim().is_empty() && !k.trim().is_empty());
                if ui.add_enabled(ready, egui::Button::new(RichText::new("Go Live").strong()).fill(theme::live())).clicked() {
                    go = true;
                }
                if ui.button("Cancel").clicked() {
                    cancel = true;
                }
            });
        });
        if go {
            let keys: std::collections::HashMap<String, (String, String)> =
                entries.iter().map(|(n, s, k)| (n.clone(), (s.trim().to_string(), k.trim().to_string()))).collect();
            self.session_prompt = None;
            self.start_in_background(StartKind::Stream, move |c| match c.start_streaming_with(&keys) {
                Ok(()) => ("Going live…".into(), false),
                Err(e) => (format!("Couldn't start stream: {e}"), true),
            });
        } else if cancel {
            self.session_prompt = None;
        }
    }

    pub(super) fn import_report_window(&mut self, ctx: &egui::Context) {
        let Some((name, r)) = &self.import_report else { return };
        let mut open = true;
        egui::Window::new("Imported from OBS").open(&mut open).default_width(460.0).show(ctx, |ui| {
            ui.label(format!("Created scene collection \"{name}\": {} scenes, {} sources, {} filters.", r.scenes, r.items, r.filters));
            if r.skipped.is_empty() {
                ui.colored_label(theme::ok(), "Everything was imported.");
            } else {
                ui.label(RichText::new("Needs attention:").strong());
                egui::ScrollArea::vertical().max_height(260.0).show(ui, |ui| {
                    for s in &r.skipped {
                        ui.label(RichText::new(format!("• {s}")).small());
                    }
                });
            }
        });
        if !open {
            self.import_report = None;
        }
    }
}
