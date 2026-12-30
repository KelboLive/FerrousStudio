//! Scene library management.
//!
//! This module handles scene library management.

// Moved verbatim from app/mod.rs (APP-SPLIT-PLAN-2, commit 3).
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
        if ui.button(menu_text(Icon::Plus, "New")).clicked() {
            let name = self.library.unique_name(
                kind,
                if kind == Kind::Profile {
                    "Profile"
                } else {
                    "Scenes"
                },
            );
            let saved = match kind {
                Kind::Profile => self.library.save_profile(&name, &Settings::default()),
                Kind::Collection => self
                    .library
                    .save_collection(&name, &SceneCollection::default()),
            };
            // Only switch to a library that was actually written; a failed save must not
            // leave the app pointing at something that doesn't exist.
            match saved {
                Ok(()) => self.switch_library(kind, name),
                Err(e) => {
                    let what = if kind == Kind::Profile {
                        "profile"
                    } else {
                        "scene collection"
                    };
                    self.toast(format!("Can't create {what} \"{name}\": {e}"), true);
                }
            }
            ui.close();
        }
        if widgets::tip(ui.button(menu_text(Icon::Copy, "Duplicate")), "Duplicate").clicked() {
            let name = self.library.unique_name(kind, &format!("{current} copy"));
            let saved = match kind {
                Kind::Profile => self.library.save_profile(&name, &self.settings),
                Kind::Collection => self.library.save_collection(&name, &self.scenes),
            };
            match saved {
                Ok(()) => self.switch_library(kind, name),
                Err(e) => {
                    let what = if kind == Kind::Profile {
                        "profile"
                    } else {
                        "scene collection"
                    };
                    self.toast(format!("Can't duplicate into {what} \"{name}\": {e}"), true);
                }
            }
            ui.close();
        }
        crate::kit::form_menu(ui, menu_text(Icon::Rename, "Rename"), |ui| {
            ui.set_width(300.0);
            let id = egui::Id::new(("rename_lib", kind == Kind::Profile));
            let mut buf = ui
                .data_mut(|d| d.get_temp::<String>(id))
                .unwrap_or_else(|| current.clone());
            let go = crate::kit::name_row(ui, &mut buf, "Name", "Rename");
            ui.data_mut(|d| d.insert_temp(id, buf.clone()));
            if go {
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
        if ui
            .add_enabled(
                names.len() > 1,
                egui::Button::new(menu_text(Icon::Trash, "Remove")),
            )
            .clicked()
        {
            self.scene_saves.flush();
            if let Err(e) = self.library.remove(kind, &current) {
                self.toast(e.to_string(), true);
            } else {
                let next = names
                    .iter()
                    .find(|n| **n != current)
                    .cloned()
                    .unwrap_or_default();
                self.switch_library_unsaved(kind, next);
            }
            ui.close();
        }
        if kind == Kind::Collection {
            ui.separator();
            if ui
                .button(menu_text(Icon::Import, "Import from OBS Studio…"))
                .clicked()
            {
                self.obs_wizard = Some(crate::obs_import::Wizard::open());
                ui.close();
            }
        }
    }

    pub(super) fn switch_library(&mut self, kind: ferrous_core::library::Kind, name: String) {
        // Save the one we're leaving first.
        match kind {
            ferrous_core::library::Kind::Profile => {
                let _ = self
                    .library
                    .save_profile(&self.active.profile, &self.settings);
            }
            ferrous_core::library::Kind::Collection => self.save_scenes_if_changed(true),
        }
        self.switch_library_unsaved(kind, name);
    }

    pub(super) fn switch_library_unsaved(
        &mut self,
        kind: ferrous_core::library::Kind,
        name: String,
    ) {
        match kind {
            ferrous_core::library::Kind::Profile => {
                let s = self.library.load_profile(&name);
                match self.engine.apply_settings(s.clone()) {
                    Ok(()) => {
                        self.settings = s;
                        self.layout = crate::layout::Layout::load_migrated(&mut self.settings.ui);
                        self.active.profile = name;
                        // The dedup cache belongs to the profile we just left.
                        self.saved_settings = None;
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
}
