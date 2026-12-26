use super::*;

impl SettingsWindow {
    pub(in crate::settings_ui) fn appearance(&mut self, ui: &mut egui::Ui) {
        let focus = self.pending_field_path();
        let focus = focus.as_deref();
        title(ui, "Look");
        let (cols, w) = grid(ui.available_width(), 170.0, 12.0);
        let looks = theme::PALETTES.len() + 1;
        let cols = cols.min(looks);
        let w = w.min(230.0);
        for start in (0..looks).step_by(cols) {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 12.0;
                for i in start..(start + cols).min(looks) {
                    let contrast = self.draft.ui.high_contrast;
                    let ui_ = &mut self.draft.ui;
                    match theme::PALETTES.get(i) {
                        Some(t) => {
                            let on = ui_.theme == t.id && !contrast;
                            let inks = [t.bg, t.panel, t.accent];
                            let r = look_card(ui, w, t.name, inks, on).on_hover_text(t.tagline);
                            if r.clicked() {
                                ui_.theme = t.id.to_string();
                                ui_.high_contrast = false;
                            }
                            if on {
                                focus_mark(ui, r, "ui.theme", focus);
                            }
                        }
                        None => {
                            let yellow = egui::Color32::from_rgb(255, 224, 74);
                            let inks = [egui::Color32::BLACK, egui::Color32::WHITE, yellow];
                            let r = look_card(ui, w, "High contrast", inks, contrast)
                                .on_hover_text("Black background, white text and strong outlines. Easier on tired or low-vision eyes.");
                            if r.clicked() {
                                ui_.high_contrast = !contrast;
                            }
                            focus_mark(ui, r, "ui.high_contrast", focus);
                        }
                    }
                }
            });
            ui.add_space(6.0);
        }
        ui.add_space(4.0);
        card(ui, |ui| {
            if self.draft.ui.theme == "glass" {
                let what = "Frosted and Full let the backdrop glow through";
                row(ui, "ui.glass", "Panels", what, focus, |ui| {
                    let labels = ["Solid", "Frosted", "Full"];
                    let now = usize::from(self.draft.ui.glass.min(2));
                    if let Some(i) = segments(ui, "glass", "Panel style", &labels, now) {
                        self.draft.ui.glass = i as u8;
                    }
                });
            }
            let what = "Ctrl with + or \u{2212} changes it anywhere, Ctrl+0 puts it back";
            row(ui, "ui.ui_scale", "Size of everything", what, focus, |ui| {
                let sizes = [0.85, 1.0, 1.25, 1.5, 2.0];
                let labels = ["Small", "Normal", "Large", "Larger", "Huge"];
                let now = self.draft.ui.ui_scale;
                let on = sizes.iter().position(|v| (now - v).abs() < 0.04);
                if let Some(i) =
                    segments(ui, "ui_scale", "Interface size", &labels, on.unwrap_or(9))
                {
                    self.draft.ui.ui_scale = sizes[i];
                }
            });
            let what = "Menus, search and live status share the top row. Off brings back the Windows title bar";
            flag(
                ui,
                "ui.one_bar",
                "One top bar",
                what,
                focus,
                &mut self.draft.ui.one_bar,
            );
            let what = "Short fades and slides. They cost nothing while nothing moves";
            flag(
                ui,
                "ui.animations",
                "Animations",
                what,
                focus,
                &mut self.draft.ui.animations,
            );
            let what = "Meters get a pattern in the loud zones, and colors that don't rely on red against green";
            flag(
                ui,
                "ui.meter_patterns",
                "Color-blind friendly meters",
                what,
                focus,
                &mut self.draft.ui.meter_patterns,
            );
            let what = "How often this window redraws. Your video's frame rate is not affected";
            row(ui, "ui.max_fps", "Window frame rate", what, focus, |ui| {
                let label = |v: u32| {
                    if v == 0 {
                        "Unlimited".to_string()
                    } else {
                        format!("{v} fps")
                    }
                };
                pick(
                    ui,
                    "ui_max_fps",
                    "Window frame rate",
                    &label(self.draft.ui.max_fps),
                    150.0,
                    |ui| {
                        for v in [30, 60, 120, 144, 240, 0] {
                            ui.selectable_value(&mut self.draft.ui.max_fps, v, label(v));
                        }
                    },
                );
            });
        });

        title(ui, "Before you go live");
        card(ui, |ui| {
            let what =
                "A missing stream key, a muted mic, a full drive and similar, with a fix for each";
            flag(
                ui,
                "ui.preflight",
                "Check for problems first",
                what,
                focus,
                &mut self.draft.ui.preflight,
            );
            let mut eric = !self.draft.ui.eric_dismissed;
            let what = "Your pre-stream helper. What would stop your stream always shows";
            if flag(ui, "ui.eric_dismissed", "Show Eric", what, focus, &mut eric).changed() {
                self.draft.ui.eric_dismissed = !eric;
            }
            if eric {
                flag(
                    ui,
                    "ui.eric_animated",
                    "Eric moves",
                    "Sways, blinks, waves and fidgets",
                    focus,
                    &mut self.draft.ui.eric_animated,
                );
                flag(
                    ui,
                    "ui.eric_quips",
                    "Eric jokes",
                    "A joke on his cards, and an answer when you click him",
                    focus,
                    &mut self.draft.ui.eric_quips,
                );
            }
            let what = "So a stray click can't end your show. A hotkey pressed in your game still stops it at once";
            flag(
                ui,
                "ui.confirm_stop",
                "Ask before stopping a stream",
                what,
                focus,
                &mut self.draft.ui.confirm_stop,
            );
        });

        title(ui, "Updates");
        card(ui, |ui| {
            let what = format!(
                "You have {}. Nothing about you or this PC is sent",
                crate::update::CURRENT
            );
            flag(
                ui,
                "ui.check_updates",
                "Check for updates when Ferrous Studio starts",
                &what,
                focus,
                &mut self.draft.ui.check_updates,
            );
        });
    }
}

/// A look, as a small picture of the window in its colours.
fn look_card(
    ui: &mut egui::Ui,
    w: f32,
    name: &str,
    [bg, panel, accent]: [egui::Color32; 3],
    on: bool,
) -> egui::Response {
    let (r, resp) = ui.allocate_exact_size(egui::vec2(w, 104.0), egui::Sense::click());
    let radius = theme::radius_card();
    let p = ui.painter();
    p.rect_filled(r, radius, theme::card_fill());
    theme::raise(p, r, radius);
    let inner = egui::Rect::from_min_size(r.min + egui::vec2(8.0, 8.0), egui::vec2(w - 16.0, 62.0));
    p.rect_filled(inner, theme::radius_control(), bg);
    let blocks = inner.shrink(8.0);
    let gap = 5.0;
    let last = blocks.width() * 0.18;
    let first = blocks.width() * 0.27;
    let at = |x: f32, w: f32| {
        egui::Rect::from_min_size(
            egui::pos2(blocks.left() + x, blocks.top()),
            egui::vec2(w, blocks.height()),
        )
    };
    let lift = panel.lerp_to_gamma(egui::Color32::WHITE, 0.07);
    p.rect_filled(at(0.0, first), 5.0, lift);
    p.rect_filled(
        at(first + gap, blocks.width() - first - last - 2.0 * gap),
        5.0,
        lift,
    );
    p.rect_filled(at(blocks.width() - last, last), 5.0, accent);
    let c = egui::pos2(r.center().x, r.bottom() - 17.0);
    p.text(
        c,
        egui::Align2::CENTER_CENTER,
        name,
        theme::font_display(13.0),
        theme::text(),
    );
    if on || resp.has_focus() || resp.hovered() {
        let ink = if on {
            theme::accent()
        } else {
            theme::line_soft()
        };
        p.rect_stroke(
            r,
            radius,
            egui::Stroke::new(2.0, ink),
            egui::StrokeKind::Inside,
        );
    }
    resp.widget_info(|| {
        egui::WidgetInfo::selected(
            egui::Role::Button,
            true,
            on,
            format!("Interface style: {name}"),
        )
    });
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}
