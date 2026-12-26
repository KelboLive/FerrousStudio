// Moved verbatim from app/mod.rs (APP-SPLIT-PLAN-2, commit 3).
use super::sources::SourceAction;
use super::*;

impl FerrousApp {
    pub(super) fn top_bar(&mut self, ui: &mut egui::Ui) {
        // One 28 pt chrome row (docs/archive/UI-POLISH.md §6.2): equal menu padding, the
        // shared 8 pt inline gap, and the 12 pt body baseline under the 13 pt title.
        ui.spacing_mut().interact_size.y = theme::control_height();
        ui.spacing_mut().button_padding = Vec2::new(theme::SPACE_M, 0.0);
        ui.spacing_mut().item_spacing.x = theme::SPACE_XS;
        {
            // A menu is a label, not a button: no frame at rest (the bar's hairline
            // is the surface's one separator) and the hover fill is its only state.
            let v = ui.visuals_mut();
            for w in [&mut v.widgets.inactive, &mut v.widgets.open] {
                w.weak_bg_fill = Color32::TRANSPARENT;
                w.bg_fill = Color32::TRANSPARENT;
                w.bg_stroke = Stroke::NONE;
            }
            v.widgets.hovered.bg_stroke = Stroke::NONE;
        }
        let simple = self.settings.ui.simple_mode;
        ui.horizontal_centered(|ui| {
            let logo = ui.add(
                egui::Image::new(&self.logo)
                    .fit_to_exact_size(Vec2::splat(26.0))
                    .alt_text("Ferrous Studio")
                    .sense(Sense::hover()),
            );
            logo.on_hover_ui(|ui| {
                ui.horizontal(|ui| {
                    ui.add(egui::Image::new(&self.logo).fit_to_exact_size(Vec2::splat(40.0)));
                    ui.add_space(theme::SPACE_XS);
                    ui.vertical(|ui| {
                        ui.spacing_mut().item_spacing.y = 2.0;
                        ui.label(
                            RichText::new("Ferrous Studio")
                                .font(theme::font_display(theme::TYPE_TITLE))
                                .color(theme::text()),
                        );
                        ui.label(
                            RichText::new(format!("Version {}", crate::update::CURRENT))
                                .font(theme::font_ui(theme::TYPE_BODY))
                                .color(theme::muted()),
                        );
                    });
                });
            });
            ui.add_space(theme::SPACE_XS);
            let menu = |text: &str| {
                RichText::new(text)
                    .font(theme::font_ui(theme::TYPE_BODY))
                    .color(theme::text())
            };
            ui.menu_button(menu("File"), |ui| {
                if ui.button(menu_text(Icon::Import, "Import from OBS Studio…")).clicked() {
                    self.obs_wizard = Some(crate::obs_import::Wizard::open());
                    ui.close();
                }
                ui.separator();
                if ui.add(egui::Button::new(menu_text(Icon::Gear, "Settings…")).shortcut_text("Ctrl+,")).clicked() {
                    self.settings_win.open_with(&self.settings, &self.scenes);
                    ui.close();
                }
                ui.separator();
                if ui.button(menu_text(Icon::Folder, "Open recordings folder")).clicked() {
                    open_folder(&self.engine.settings().record.folder);
                    ui.close();
                }
                if ui.button(menu_text(Icon::Folder, "Open config folder")).clicked() {
                    open_folder(&ferrous_core::paths::config_dir());
                    ui.close();
                }
                ui.separator();
                if ui.button(menu_text(Icon::Eject, "Exit")).clicked() {
                    ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
                }
            });
            ui.menu_button(menu("Edit"), |ui| self.edit_menu(ui));
            crate::kit::form_menu(ui, menu("View"), |ui| {
                ui.set_width(330.0);
                // Simple / Advanced: which app this is, so it leads the menu.
                if let Some(simple_now) = mode_switch(ui, simple) {
                    if simple_now != simple {
                        self.set_simple_mode(simple_now);
                    }
                }
                if simple {
                    return;
                }
                ui.separator();
                crate::docks::preview_menu(ui, &mut self.settings.ui);
                ui.separator();
                if ui
                    .button(menu_text(Icon::Fit, "Focus mode: preview + controls"))
                    .on_hover_text("Closes every other dock so the picture and the record/stream buttons have the window. Reopen panels from this menu when you need them.")
                    .clicked()
                {
                    self.layout.open(crate::layout::Dock::Preview);
                    self.layout.open(crate::layout::Dock::Controls);
                    for d in crate::layout::ALL {
                        if d != crate::layout::Dock::Preview && d != crate::layout::Dock::Controls {
                            self.layout.close(d);
                        }
                    }
                    self.toast("Focus mode: reopen panels from View → Docks.", false);
                    ui.close();
                }
                ui.separator();
                crate::kit::menu_group(ui, |ui| {
                    crate::kit::switch(ui, &mut self.projector_open, "Program projector")
                        .on_hover_text("A window with the live program. Drag it to another monitor and double-click it for full screen.");
                    crate::kit::switch(ui, &mut self.multiview_open, "Multiview (all scenes)")
                        .on_hover_text("Every scene at once; click one to switch. Starts the sources of scenes that aren't live while it's open.");
                });
            });
            if !simple {
                // It stays open, so several can be switched in one go.
                crate::kit::form_menu(ui, menu("Docks"), |ui| {
                    if crate::docks::view_menu(
                        ui,
                        &mut self.layout,
                        &mut self.settings.ui,
                        &mut self.layout_name,
                    ) {
                        self.dock_editor = Some(self.settings.ui.custom_docks.clone());
                    }
                });
                ui.menu_button(menu("Profile"), |ui| {
                    self.library_menu(ui, ferrous_core::library::Kind::Profile)
                });
                ui.menu_button(menu("Scene Collection"), |ui| {
                    self.library_menu(ui, ferrous_core::library::Kind::Collection)
                });
            }
            ui.menu_button(menu("Tools"), |ui| {
                #[cfg(windows)]
                {
                    let dll = std::env::current_exe().ok().and_then(|e| e.parent().map(|d| d.join("ferrous_vcam.dll")));
                    let installed = ferrous_vcam::win::installed();
                    let label = if installed { "Reinstall Virtual Camera…" } else { "Install Virtual Camera…" };
                    if ui.add_enabled(dll.as_ref().is_some_and(|d| d.exists()), egui::Button::new(menu_text(Icon::Webcam, label))).on_hover_text("Registers Ferrous Studio's camera with Windows (asks for administrator rights once)").clicked() {
                        if let Some(d) = &dll {
                            match ferrous_vcam::win::install(d) {
                                Ok(()) => self.toast("Virtual camera installed", false),
                                Err(e) => self.toast(format!("{e:#}"), true),
                            }
                        }
                        ui.close();
                    }
                    if installed {
                        // Destructive: its own group, after a separator.
                        ui.separator();
                        if ui.button(super::sources::menu_danger("Uninstall Virtual Camera…")).clicked() {
                            if let Some(d) = &dll {
                                match ferrous_vcam::win::uninstall(d) {
                                    Ok(()) => self.toast("Virtual camera removed", false),
                                    Err(e) => self.toast(format!("{e:#}"), true),
                                }
                            }
                            ui.close();
                        }
                    }
                    ui.separator();
                }
                if !simple && ui.button(menu_text(Icon::Gauge, "Set up again…")).clicked() {
                    self.setup = Some(crate::setup::Setup::new(&self.settings));
                    ui.close();
                }
                if ui.button(menu_text(Icon::Lightning, "Quick setup…")).clicked() {
                    self.wizard = Some(crate::wizard::Wizard::new(&self.settings));
                    ui.close();
                }
            });
            ui.menu_button(menu("Help"), |ui| {
                if ui.button(menu_text(Icon::Question, "User guide")).clicked() {
                    ui.ctx().open_url(egui::OpenUrl::new_tab("https://github.com/KelboLive/FerrousStudio/blob/main/docs/GUIDE.md"));
                    ui.close();
                }
                ui.separator();
                if ui.add(egui::Button::new(menu_text(Icon::Search, "Search everything…")).shortcut_text("Ctrl+K")).clicked() {
                    self.palette.toggle();
                    ui.close();
                }
                if ui.button(menu_text(Icon::Star, "Quick tour")).clicked() {
                    self.tour_step = 0;
                    self.settings.ui.tour_done = false;
                    ui.close();
                }
                if ui.button(menu_text(Icon::Wrench, "Troubleshooting")).clicked() {
                    self.troubleshooting = true;
                    ui.close();
                }
                if ui
                    .button(menu_text(Icon::Download, "Save diagnostics…"))
                    .on_hover_text("A zip with the log, settings (passwords and keys removed), monitors and encoder list, to attach to a bug report.")
                    .clicked()
                {
                    self.save_diagnostics();
                    ui.close();
                }
                if ui
                    .button(menu_text(Icon::Megaphone, "Report a problem…"))
                    .on_hover_text("Explains what a diagnostics bundle is, saves it, and opens the issue tracker. Nothing is uploaded.")
                    .clicked()
                {
                    self.report.open();
                    ui.close();
                }
                ui.separator();
                if ui.add(egui::Button::new(menu_text(Icon::Download, "Check for updates…")).shortcut_text(crate::update::CURRENT)).on_hover_text("Asks GitHub for the latest release.").clicked() {
                    self.update_check.check_now(ui.ctx());
                    ui.close();
                }
            });
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui.available_width() > 180.0 && search_box(ui).clicked() {
                    self.palette.toggle();
                }
                ui.add_space(theme::SPACE_S);
                let st = self.engine.status();
                if st.streaming.active || st.streaming.reconnecting {
                    let text = if st.streaming.reconnecting && !st.streaming.active {
                        "Reconnecting".to_string()
                    } else {
                        format!("Live {}", fmt_duration(st.streaming.elapsed))
                    };
                    status_pill(ui, &text, theme::live());
                }
                if st.recording.active {
                    status_pill(
                        ui,
                        &format!("Rec {}", fmt_duration(st.recording.elapsed)),
                        theme::rec(),
                    );
                }
            });
        });
    }

    /// Undo and what can be done to the selected source, as OBS's Edit menu has it.
    fn edit_menu(&mut self, ui: &mut egui::Ui) {
        ui.set_min_width(230.0);
        let row = |ui: &mut egui::Ui, on: bool, icon: Icon, text: &str, key: &str| {
            let hit = ui
                .add_enabled(
                    on,
                    egui::Button::new(menu_text(icon, text)).shortcut_text(key),
                )
                .clicked();
            if hit {
                ui.close();
            }
            hit
        };
        let undo = named("Undo", self.history.undo_label());
        if row(ui, self.history.can_undo(), Icon::Undo, &undo, "Ctrl+Z") {
            self.undo_edit();
        }
        if row(
            ui,
            self.history.can_redo(),
            Icon::Redo,
            &named("Redo", self.history.redo_label()),
            "Ctrl+Shift+Z",
        ) {
            self.redo_edit();
        }
        ui.separator();
        let sel = self.selected;
        let on = sel.is_some();
        let mut action = None;
        if row(ui, on, Icon::Copy, "Copy source", "Ctrl+C") {
            action = Some(SourceAction::Copy);
        }
        if row(
            ui,
            self.clip_item.is_some(),
            Icon::Import,
            "Paste source",
            "Ctrl+V",
        ) {
            self.source_action(sel.unwrap_or(0), SourceAction::PasteReference, false);
        }
        if row(ui, on, Icon::Rename, "Rename source", "F2") {
            action = Some(SourceAction::Rename);
        }
        if row(ui, on, Icon::Trash, "Remove source", "Del") {
            action = Some(SourceAction::Remove);
        }
        ui.separator();
        ui.add_enabled_ui(on, |ui| {
            ui.menu_button(menu_text(Icon::Transform, "Transform"), |ui| {
                if let Some(a) = super::sources::transform_menu(ui) {
                    action = Some(a);
                    ui.close();
                }
            });
        });
        ui.separator();
        if row(ui, on, Icon::Group, "Group", "Ctrl+G") {
            action = Some(SourceAction::Group);
        }
        let group = sel.is_some_and(|id| self.is_group(id));
        if row(ui, group, Icon::Layers, "Ungroup", "Ctrl+Shift+G") {
            action = Some(SourceAction::Ungroup);
        }
        if let (Some(id), Some(a)) = (sel, action) {
            let vert = self.editing_vertical();
            self.source_action(id, a, vert);
        }
    }
}

/// "Undo" and what it takes back, cut where it would make the menu too wide.
fn named(verb: &str, what: Option<String>) -> String {
    let Some(what) = what else {
        return verb.into();
    };
    let long = what.chars().count() > 34;
    let what: String = what.chars().take(if long { 33 } else { 34 }).collect();
    format!("{verb} {}{}", what.trim_end(), if long { "…" } else { "" })
}

/// The search field's look: it opens the command search (Ctrl+K), where the typing happens.
fn search_box(ui: &mut egui::Ui) -> egui::Response {
    let room = ui.available_width() - theme::SPACE_M;
    let w = if room > 320.0 { 236.0 } else { 34.0 };
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, 30.0), Sense::click());
    let p = ui.painter();
    let fill = if resp.hovered() {
        theme::hover_fill()
    } else {
        theme::well()
    };
    p.rect_filled(rect, theme::radius_control(), fill);
    icons::paint(
        p,
        Rect::from_center_size(
            egui::pos2(rect.left() + 17.0, rect.center().y),
            Vec2::splat(16.0),
        ),
        Icon::Search,
        theme::muted(),
    );
    if w > 100.0 {
        let font = theme::font_ui(theme::TYPE_MICRO);
        p.text(
            egui::pos2(rect.left() + 34.0, rect.center().y),
            Align2::LEFT_CENTER,
            "Search anything",
            font.clone(),
            theme::muted(),
        );
        p.text(
            egui::pos2(rect.right() - 12.0, rect.center().y),
            Align2::RIGHT_CENTER,
            "Ctrl+K",
            font,
            theme::muted(),
        );
    }
    if resp.has_focus() {
        p.rect_stroke(
            rect,
            theme::radius_control(),
            theme::focus_ring(),
            StrokeKind::Inside,
        );
    }
    if resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, "Search anything"));
    resp.on_hover_text("Find any setting, action, scene or source")
}
