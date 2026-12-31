//! The Look (appearance) settings tab: theme palettes and high-contrast mode.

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
                            let inks = [t.bg, t.panel, t.surface, t.muted, t.accent];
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
                            let grey = egui::Color32::from_gray;
                            // The accent is the chosen style's, as it is in the app.
                            let accent = theme::accent();
                            let inks = [grey(0), grey(10), grey(120), grey(255), accent];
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
            ui.add_space(theme::row_gap());
        }
        ui.add_space(theme::SPACE_XS);
        card(ui, |ui| {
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
                        "Automatic (60 fps)".to_string()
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
    [bg, panel, raised, ink, accent]: [egui::Color32; 5],
    on: bool,
) -> egui::Response {
    let (r, resp) = ui.allocate_exact_size(egui::vec2(w, 120.0), egui::Sense::click());
    let radius = theme::radius_card();
    let p = ui.painter();
    p.rect_filled(r, radius, theme::card_fill());
    theme::raise(p, r, radius);
    let screen =
        egui::Rect::from_min_size(r.min + egui::vec2(8.0, 8.0), egui::vec2(w - 16.0, 78.0));
    miniature(p, screen, [bg, panel, raised, ink, accent]);
    let c = egui::pos2(r.center().x, r.bottom() - 17.0);
    p.text(
        c,
        egui::Align2::CENTER_CENTER,
        name,
        theme::font_display(theme::TYPE_SECONDARY),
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

/// The app in small, in a style's own colours: the top bar, the picture, and the panels under it.
fn miniature(
    p: &egui::Painter,
    r: egui::Rect,
    [bg, panel, raised, ink, accent]: [egui::Color32; 5],
) {
    use egui::{pos2, vec2, Rect};
    let block = |x: f32, y: f32, w: f32, h: f32, round: f32, c: egui::Color32| {
        p.rect_filled(
            Rect::from_min_size(r.min + vec2(x, y), vec2(w, h)),
            round,
            c,
        );
    };
    let line = ink.gamma_multiply(0.75);
    p.rect_filled(r, 6.0, panel);
    block(6.0, 5.0, 5.0, 5.0, 1.5, accent);
    for i in 0..3 {
        block(15.0 + i as f32 * 13.0, 6.5, 9.0, 2.0, 1.0, line);
    }
    block(r.width() - 12.0, 5.5, 4.0, 4.0, 1.0, line);
    // The picture: dusk over a hill.
    let (top, tall) = (14.0, 32.0);
    block(0.0, top, r.width(), tall, 0.0, bg);
    let view = Rect::from_center_size(
        pos2(r.center().x, r.top() + top + tall / 2.0),
        vec2(48.0, 27.0),
    );
    let (sky, dusk) = (
        egui::Color32::from_rgb(0x2b, 0x3f, 0x78),
        egui::Color32::from_rgb(0xd9, 0x8a, 0x6b),
    );
    theme::gradient_down(p, view, sky, dusk, 3.0);
    p.circle_filled(
        view.center() + vec2(9.0, -4.0),
        4.0,
        egui::Color32::from_rgb(0xf4, 0xc9, 0x93),
    );
    // Three panels: a list with a chosen row, two volume strips, and the button.
    let y = top + tall + 5.0;
    let third = (r.width() - 24.0) / 3.0;
    let chosen = raised.lerp_to_gamma(accent, 0.3);
    for (i, c) in [chosen, raised, raised].into_iter().enumerate() {
        block(6.0, y + i as f32 * 8.0, third, 6.0, 2.0, c);
    }
    let x = 12.0 + third;
    for i in 0..2 {
        let strip = (third - 4.0) / 2.0;
        let at = x + i as f32 * (strip + 4.0);
        block(at, y, strip, 22.0, 2.5, raised);
        block(at + strip / 2.0 - 1.0, y + 7.0, 2.0, 12.0, 1.0, accent);
        block(
            at + strip / 2.0 - 3.5,
            y + 5.0,
            7.0,
            3.5,
            1.2,
            egui::Color32::from_gray(225),
        );
    }
    let x = 18.0 + third * 2.0;
    block(x, y, third, 9.0, 2.5, accent);
    block(x, y + 11.5, third, 4.5, 2.0, raised);
    block(x, y + 18.0, third, 4.5, 2.0, raised);
}
