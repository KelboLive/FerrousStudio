// Moved verbatim from settings_ui.rs (APP-SPLIT-PLAN-2, commit 2).
use super::*;

impl SettingsWindow {
    pub(in crate::settings_ui) fn appearance(&mut self, ui: &mut egui::Ui) {
        let focus = self.pending_field_path();
        section(ui, "Appearance");
        ui.label(
            RichText::new("Pick a style; it previews as you click and is kept when you press OK.")
                .font(theme::font_ui(theme::TYPE_MICRO))
                .color(theme::muted()),
        );
        ui.add_space(theme::SPACE_S);
        let cell = egui::vec2(210.0, 88.0);
        let per_row = ((ui.available_width() + theme::SPACE_S) / (cell.x + theme::SPACE_S))
            .floor()
            .max(1.0) as usize;
        for row in theme::PALETTES.chunks(per_row) {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = theme::SPACE_S;
                for t in row {
                    let (rect, resp) = ui.allocate_exact_size(cell, egui::Sense::click());
                    let chosen = self.draft.ui.theme == t.id;
                    resp.widget_info(|| {
                        egui::WidgetInfo::selected(
                            egui::Role::Button,
                            true,
                            chosen,
                            format!("Interface style: {}", t.name),
                        )
                    });
                    let p = ui.painter();
                    // A miniature of the shell: page, a panel with its hairline,
                    // and the accent used for state.
                    p.rect_filled(rect, theme::radius() as u8, t.bg);
                    let panel = egui::Rect::from_min_max(
                        egui::pos2(rect.left() + 10.0, rect.top() + 30.0),
                        egui::pos2(rect.right() - 10.0, rect.bottom() - 10.0),
                    );
                    p.rect_filled(panel, t.radius_sm as u8, t.panel);
                    p.rect_stroke(
                        panel,
                        t.radius_sm as u8,
                        egui::Stroke::new(1.0, t.border),
                        egui::StrokeKind::Inside,
                    );
                    let bar = egui::Rect::from_min_max(
                        egui::pos2(panel.left() + 8.0, panel.top() + 9.0),
                        egui::pos2(panel.left() + 56.0, panel.top() + 15.0),
                    );
                    theme::gradient_rect(p, bar, t.accent, t.accent2, 3.0);
                    let dot = egui::pos2(panel.left() + 8.0, panel.bottom() - 12.0);
                    p.circle_filled(dot, 3.0, t.muted);
                    p.text(
                        rect.left_top() + egui::vec2(10.0, 8.0),
                        egui::Align2::LEFT_TOP,
                        t.name,
                        theme::font_display(theme::TYPE_TITLE),
                        t.text,
                    );
                    p.text(
                        egui::pos2(panel.left() + 12.0, panel.bottom() - 14.0),
                        egui::Align2::LEFT_CENTER,
                        t.tagline,
                        theme::font_ui(theme::TYPE_MICRO),
                        t.muted,
                    );
                    p.rect_stroke(
                        rect,
                        theme::radius() as u8,
                        egui::Stroke::new(
                            if chosen { 2.0 } else { 1.0 },
                            if chosen { t.accent } else { t.border },
                        ),
                        egui::StrokeKind::Inside,
                    );
                    if resp.has_focus() {
                        p.rect_stroke(
                            rect,
                            theme::radius() as u8,
                            theme::focus_ring(),
                            egui::StrokeKind::Inside,
                        );
                    }
                    let activated = resp.has_focus()
                        && ui.input(|i| {
                            i.key_pressed(egui::Key::Enter) || i.key_pressed(egui::Key::Space)
                        });
                    if resp.clicked() || activated {
                        self.draft.ui.theme = t.id.to_string();
                    }
                    let resp = resp.on_hover_text(t.tagline);
                    if chosen {
                        focus_mark(ui, resp, "ui.theme", focus.as_deref());
                    }
                }
            });
            ui.add_space(theme::SPACE_S);
        }
        egui::Grid::new("appearance")
            .num_columns(2)
            .spacing([theme::SPACE_L, theme::SPACE_S])
            .show(ui, |ui| {
                if self.draft.ui.theme == "glass" {
                    focus_row_label(ui, "ui.glass", "Panel style", focus.as_deref());
                    let name =
                        ["Solid", "Frosted", "Full"][usize::from(self.draft.ui.glass.min(2))];
                    egui::ComboBox::from_id_salt("glass")
                        .selected_text(name)
                        .show_ui(ui, |ui| {
                            for (i, n) in ["Solid", "Frosted", "Full"].iter().enumerate() {
                                ui.selectable_value(&mut self.draft.ui.glass, i as u8, *n);
                            }
                        })
                        .response
                        .accessible_name("Panel style");
                    ui.end_row();
                    hint_row(
                        ui,
                        "Solid is opaque; Frosted and Full let the backdrop glow through. Full \
                         adds the light sheen.",
                    );
                }
                focus_row_label(ui, "ui.max_fps", "Window frame rate", focus.as_deref());
                let label = |v: u32| {
                    if v == 0 {
                        "Unlimited".to_string()
                    } else {
                        format!("{v} fps")
                    }
                };
                egui::ComboBox::from_id_salt("ui_max_fps")
                    .selected_text(label(self.draft.ui.max_fps))
                    .show_ui(ui, |ui| {
                        for v in [30, 60, 120, 144, 240, 0] {
                            ui.selectable_value(&mut self.draft.ui.max_fps, v, label(v));
                        }
                    })
                    .response
                    .accessible_name("Window frame rate");
                ui.end_row();
                hint_row(
                    ui,
                    "The most times a second Ferrous Studio redraws its own window. It doesn't \
                     change your video's frame rate. Lower uses less GPU.",
                );
            });
        section(ui, "Accessibility");
        egui::Grid::new("appearance_a11y")
            .num_columns(2)
            .spacing([theme::SPACE_L, theme::SPACE_S])
            .show(ui, |ui| {
                focus_row_label(ui, "ui.ui_scale", "Interface size", focus.as_deref());
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = theme::SPACE_XS;
                    for (label, v) in [
                        ("Small", 0.85),
                        ("Normal", 1.0),
                        ("Large", 1.25),
                        ("Larger", 1.5),
                        ("Huge", 2.0),
                    ] {
                        if ui
                            .selectable_label((self.draft.ui.ui_scale - v).abs() < 0.04, label)
                            .accessible_name(format!("Interface size: {label}"))
                            .clicked()
                        {
                            self.draft.ui.ui_scale = v;
                        }
                    }
                });
                ui.end_row();
                hint_row(
                    ui,
                    "Makes text, buttons and everything else bigger or smaller. Ctrl + / Ctrl − \
                     / Ctrl 0 work anywhere.",
                );
            });
        let high_contrast = ui.checkbox(&mut self.draft.ui.high_contrast, "High-contrast colours").on_hover_text("Black background, white text and strong outlines. Easier on tired or low-vision eyes.");
        focus_mark(ui, high_contrast, "ui.high_contrast", focus.as_deref());
        let meter_patterns = ui.checkbox(&mut self.draft.ui.meter_patterns, "Colour-blind-friendly level meters").on_hover_text("Meters get a hatched pattern in the loud zones and a palette that doesn't rely on red versus green.");
        focus_mark(ui, meter_patterns, "ui.meter_patterns", focus.as_deref());
        section(ui, "Helpers");
        let preflight = ui.checkbox(&mut self.draft.ui.preflight, "Check for problems before recording or streaming").on_hover_text("Looks for a missing stream key, a muted microphone, a full drive and similar, and offers a one-click fix.");
        focus_mark(ui, preflight, "ui.preflight", focus.as_deref());
        ui.add_space(theme::SPACE_XS);
        let mut eric_on = !self.draft.ui.eric_dismissed;
        let eric = ui
            .checkbox(&mut eric_on, "Show Eric's warnings and tips before I go live")
            .on_hover_text("Eric checks the stream settings and points at the one to fix. Blockers always show; the 'Don't show this again' button hides warnings and tips for good.");
        let eric_changed = eric.changed();
        focus_mark(ui, eric, "ui.eric_dismissed", focus.as_deref());
        if eric_changed {
            self.draft.ui.eric_dismissed = !eric_on;
        }
        ui.add_enabled_ui(eric_on, |ui| {
            let animated = ui.checkbox(&mut self.draft.ui.eric_animated, "Animate Eric")
                .on_hover_text("Sway, blinking and the occasional twitch. Off freezes him completely; reduce-motion profiles leave him still but blinking.");
            focus_mark(ui, animated, "ui.eric_animated", focus.as_deref());
            let quips = ui.checkbox(&mut self.draft.ui.eric_quips, "Eric's quips")
                .on_hover_text("A short joke before each plain explanation. Off leaves the plain text only.");
            focus_mark(ui, quips, "ui.eric_quips", focus.as_deref());
        });
        let updates = ui.checkbox(&mut self.draft.ui.check_updates, "Check for updates at startup").on_hover_text("Asks GitHub for the latest release shortly after launch and shows a small notice. Nothing about you or this PC is sent. Help → Check for updates always runs it on demand.");
        focus_mark(ui, updates, "ui.check_updates", focus.as_deref());
        ui.add_space(theme::SPACE_M);
    }
}
