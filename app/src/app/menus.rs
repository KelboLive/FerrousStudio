// Moved verbatim from app/mod.rs (APP-SPLIT-PLAN-2, commit 3).
use super::*;

impl FerrousApp {
    pub(super) fn top_bar(&mut self, ui: &mut egui::Ui) {
        // One 28 pt chrome row (docs/UI-POLISH.md §6.2): equal menu padding, the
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
        // One baseline for the row: the menu labels are body size and egui centres
        // their boxes in the 28 pt row, so the painted title (13) and version (11)
        // are placed on that same y instead of being centred themselves.
        let baseline = theme::baseline_in(ui, ui.max_rect(), &theme::font_ui(theme::TYPE_BODY));
        ui.horizontal_centered(|ui| {
            let (logo, logo_resp) = ui.allocate_exact_size(Vec2::splat(26.0), Sense::hover());
            theme::gradient_rect(
                ui.painter(),
                logo,
                theme::accent(),
                theme::accent2(),
                theme::radius_control(),
            );
            ui.painter().text(
                logo.center(),
                Align2::CENTER_CENTER,
                "F",
                theme::font_display(theme::TYPE_TITLE),
                if theme::high_contrast() {
                    theme::on_accent()
                } else {
                    Color32::WHITE
                },
            );
            logo_resp.on_hover_ui(|ui| {
                ui.add(egui::Image::new(&self.logo).fit_to_exact_size(Vec2::splat(40.0)));
                ui.label(
                    RichText::new(format!("Ferrous Studio {}", crate::update::CURRENT)).small(),
                );
            });
            ui.add_space(theme::SPACE_S);
            // The brand: title and version chip painted on the row's baseline.
            {
                let title_font = theme::font_display(theme::TYPE_TITLE);
                let ver_font = theme::font_ui(theme::TYPE_MICRO);
                let title_w = ui
                    .painter()
                    .layout_no_wrap("Ferrous Studio".into(), title_font.clone(), theme::text())
                    .size()
                    .x;
                let ver_w = ui
                    .painter()
                    .layout_no_wrap(
                        crate::update::CURRENT.into(),
                        ver_font.clone(),
                        theme::faint(),
                    )
                    .size()
                    .x;
                let chip_pad = theme::SPACE_S;
                let (block, _) = ui.allocate_exact_size(
                    Vec2::new(
                        title_w + theme::SPACE_S + ver_w + 2.0 * chip_pad,
                        theme::control_height(),
                    ),
                    Sense::hover(),
                );
                let line = ui.ctx().fonts_mut(|f| f.row_height(&ver_font));
                let pad_y = theme::SPACE_XS / 2.0;
                let chip_x = block.left() + title_w + theme::SPACE_S;
                let chip = Rect::from_min_max(
                    egui::pos2(chip_x, baseline - line - pad_y),
                    egui::pos2(chip_x + ver_w + 2.0 * chip_pad, baseline + pad_y),
                );
                let p = ui.painter();
                p.text(
                    egui::pos2(block.left(), baseline),
                    Align2::LEFT_BOTTOM,
                    "Ferrous Studio",
                    title_font,
                    theme::text(),
                );
                p.rect_stroke(
                    chip,
                    CornerRadius::same(theme::radius_control() as u8),
                    Stroke::new(1.0, theme::line_soft()),
                    StrokeKind::Inside,
                );
                p.text(
                    egui::pos2(chip_x + chip_pad, baseline),
                    Align2::LEFT_BOTTOM,
                    crate::update::CURRENT,
                    ver_font,
                    theme::faint(),
                );
            }
            ui.add_space(theme::SPACE_L);
            let menu = |text: &str| {
                RichText::new(text)
                    .font(theme::font_ui(theme::TYPE_BODY))
                    .color(theme::muted())
            };
            ui.menu_button(menu("File"), |ui| {
                if ui.button("Import from OBS Studio…").clicked() {
                    self.obs_wizard = Some(crate::obs_import::Wizard::open());
                    ui.close();
                }
                ui.separator();
                if ui.button("Settings…   Ctrl+,").clicked() {
                    self.settings_win.open_with(&self.settings, &self.scenes);
                    ui.close();
                }
                ui.separator();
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
            if !simple {
                ui.menu_button(menu("Project"), |ui| {
                    ui.menu_button("Profile", |ui| self.library_menu(ui, ferrous_core::library::Kind::Profile));
                    ui.menu_button("Scene collection", |ui| self.library_menu(ui, ferrous_core::library::Kind::Collection));
                });
            }
            if !simple {
            ui.menu_button(menu("View"), |ui| {
                ui.label(RichText::new("Docks").strong());
                if crate::docks::view_menu(ui, &mut self.layout, &mut self.settings.ui, &mut self.layout_name) {
                    self.dock_editor = Some(self.settings.ui.custom_docks.clone());
                }
                ui.separator();
                if ui
                    .button("Focus mode: preview + controls")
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
                ui.label(RichText::new("Monitoring windows").strong());
                if ui.checkbox(&mut self.projector_open, "Program projector").on_hover_text("A window with the live program. Drag it to another monitor and double-click it for full screen.").changed() {
                    ui.close();
                }
                if ui.checkbox(&mut self.multiview_open, "Multiview (all scenes)").on_hover_text("Every scene at once; click one to switch. Starts the sources of scenes that aren't live while it's open.").changed() {
                    ui.close();
                }
            });
            }
            ui.menu_button(menu("Tools"), |ui| {
                #[cfg(windows)]
                {
                    let dll = std::env::current_exe().ok().and_then(|e| e.parent().map(|d| d.join("ferrous_vcam.dll")));
                    let installed = ferrous_vcam::win::installed();
                    let label = if installed { "Reinstall Virtual Camera…" } else { "Install Virtual Camera…" };
                    if ui.add_enabled(dll.as_ref().is_some_and(|d| d.exists()), egui::Button::new(label)).on_hover_text("Registers Ferrous Studio's camera with Windows (asks for administrator rights once)").clicked() {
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
                        if ui.button("Uninstall Virtual Camera…").clicked() {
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
                if !simple && ui.button("Setup & Benchmark…").clicked() {
                    self.setup = Some(crate::setup::Setup::new(&self.settings));
                    ui.close();
                }
                if ui.button("Auto-Configuration Wizard (quick, no benchmark)…").clicked() {
                    self.wizard = Some(crate::wizard::Wizard::new(&self.settings));
                    ui.close();
                }
            });
            ui.menu_button(menu("Help"), |ui| {
                if ui.button("User guide").clicked() {
                    ui.ctx().open_url(egui::OpenUrl::new_tab("https://github.com/KelboLive/FerrousStudio/blob/main/docs/GUIDE.md"));
                    ui.close();
                }
                ui.separator();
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
                if ui
                    .button("Report a problem…")
                    .on_hover_text("Explains what a diagnostics bundle is, saves it, and opens the issue tracker. Nothing is uploaded.")
                    .clicked()
                {
                    self.report.open();
                    ui.close();
                }
                ui.separator();
                if ui.button(format!("Check for updates…   (v{})", crate::update::CURRENT)).on_hover_text("Asks GitHub for the latest release.").clicked() {
                    self.update_check.check_now(ui.ctx());
                    ui.close();
                }
            });
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                // Simple / Advanced, always one click away: one segmented control,
                // not two labels that happen to sit next to each other.
                if let Some(simple_now) = mode_switch(ui, simple) {
                    if simple_now != self.settings.ui.simple_mode {
                        self.set_simple_mode(simple_now);
                    }
                }
                let st = self.engine.status();
                if st.streaming.active || st.streaming.reconnecting {
                    let text = if st.streaming.reconnecting && !st.streaming.active {
                        "RECONNECTING".to_string()
                    } else {
                        format!("LIVE {}", fmt_duration(st.streaming.elapsed))
                    };
                    status_pill(ui, &text, theme::live());
                }
                if st.recording.active {
                    status_pill(
                        ui,
                        &format!("REC {}", fmt_duration(st.recording.elapsed)),
                        theme::rec(),
                    );
                }
            });
        });
        // A hairline closes the chrome bar.
        let bar = ui.max_rect();
        ui.painter().hline(
            bar.x_range(),
            bar.bottom() - 0.5,
            Stroke::new(1.0, theme::line_soft()),
        );
    }
}
