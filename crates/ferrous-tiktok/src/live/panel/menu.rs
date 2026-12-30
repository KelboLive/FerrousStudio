//! The dock's compact action menus. Settings stay grouped instead of filling a tall popup.

use super::{paint::*, view::Act, *};

pub(super) fn frame() -> egui::Frame {
    egui::Frame::new()
        .fill(Color32::from_rgb(20, 23, 34))
        .stroke(egui::Stroke::new(1.0, Color32::from_rgb(65, 48, 67)))
        .corner_radius(12)
        .inner_margin(12)
}

pub(super) fn style(ui: &mut egui::Ui) {
    let width = (ui.ctx().content_rect().width() - 32.0).clamp(160.0, 300.0);
    ui.set_min_width(width.min(268.0));
    ui.set_max_width(width);
    let style = ui.style_mut();
    style.spacing.item_spacing = egui::vec2(8.0, 7.0);
    style.spacing.button_padding = egui::vec2(10.0, 7.0);
    style.spacing.interact_size.y = 30.0;
    style.spacing.scroll.floating = false;
    style.spacing.scroll.bar_width = 5.0;
    style.visuals.override_text_color = Some(SOFT);
    style.visuals.selection.bg_fill = Color32::from_rgb(88, 31, 61);
    style.visuals.selection.stroke.color = WHITE;
    style.visuals.widgets.inactive.bg_fill = Color32::from_rgb(31, 35, 48);
    style.visuals.widgets.inactive.weak_bg_fill = Color32::from_rgb(31, 35, 48);
    style.visuals.widgets.hovered.bg_fill = Color32::from_rgb(54, 37, 57);
    style.visuals.widgets.hovered.weak_bg_fill = Color32::from_rgb(54, 37, 57);
    style.visuals.widgets.hovered.bg_stroke = egui::Stroke::new(1.0, PINK.gamma_multiply(0.5));
    style.visuals.widgets.active.bg_fill = Color32::from_rgb(77, 34, 58);
    for widget in [
        &mut style.visuals.widgets.inactive,
        &mut style.visuals.widgets.hovered,
        &mut style.visuals.widgets.active,
    ] {
        widget.corner_radius = egui::CornerRadius::same(7);
    }
}

fn action(ui: &mut egui::Ui, text: &str, ink: Color32) -> bool {
    ui.add(
        egui::Button::new(RichText::new(text).color(ink))
            .min_size(egui::vec2(ui.available_width(), 32.0)),
    )
    .clicked()
}

pub(super) fn message_menu(
    ui: &mut egui::Ui,
    name: &str,
    has_handle: bool,
    question: bool,
    answered: bool,
) -> Option<MessageAction> {
    style(ui);
    egui::ScrollArea::vertical()
        .max_height((ui.ctx().content_rect().height() - 48.0).max(100.0))
        .show(ui, |ui| {
            message_contents(ui, name, has_handle, question, answered)
        })
        .inner
}

fn message_contents(
    ui: &mut egui::Ui,
    name: &str,
    has_handle: bool,
    question: bool,
    answered: bool,
) -> Option<MessageAction> {
    ui.label(RichText::new(name).strong().color(WHITE));
    ui.label(RichText::new("MESSAGE ACTIONS").small().color(SUB));
    ui.separator();
    let mut selected = None;
    for (label, value) in [
        ("Copy message", MessageAction::Copy),
        ("Pin for later", MessageAction::Pin),
        ("Show this viewer's messages", MessageAction::Filter),
    ] {
        if action(ui, label, SOFT) {
            selected = Some(value);
        }
    }
    if has_handle {
        if action(ui, "Copy @username", SOFT) {
            selected = Some(MessageAction::CopyHandle);
        }
        if action(ui, "Draft a reply", CYAN) {
            selected = Some(MessageAction::Reply);
        }
    }
    ui.separator();
    if question && !answered {
        if action(ui, "Mark answered", CYAN) {
            selected = Some(MessageAction::Answer);
        }
        if action(ui, "Dismiss question", SOFT) {
            selected = Some(MessageAction::Dismiss);
        }
    } else if action(
        ui,
        if answered {
            "Reopen question"
        } else {
            "Mark as a question"
        },
        CYAN,
    ) {
        selected = Some(MessageAction::Question);
    }
    if selected.is_some() {
        ui.close();
    }
    selected
}

impl LiveChat {
    pub(super) fn menu_ui(&mut self, ui: &mut egui::Ui, act: &mut Option<Act>) {
        style(ui);
        egui::ScrollArea::vertical()
            .max_height((ui.ctx().content_rect().height() - 48.0).max(100.0))
            .show(ui, |ui| self.menu_contents(ui, act));
    }

    fn menu_contents(&mut self, ui: &mut egui::Ui, act: &mut Option<Act>) {
        ui.label(RichText::new("LIVE chat").size(17.0).strong().color(WHITE));
        ui.label(
            RichText::new(if self.watching.is_empty() {
                "Choose an account to watch".to_owned()
            } else {
                format!("@{}", self.watching)
            })
            .small()
            .color(SUB),
        );
        ui.separator();
        if action(ui, "Watch another LIVE…", CYAN) {
            self.workflow.switch_username = self.settings.username.clone();
            self.workflow.switch_open = true;
            ui.close();
        }
        if action(
            ui,
            if self.follow {
                "Pause to read"
            } else {
                "Resume live chat"
            },
            SOFT,
        ) {
            if self.follow {
                self.message_action(0, MessageAction::Pause);
            } else {
                self.resume_feed();
            }
            ui.close();
        }
        ui.separator();
        ui.collapsing("Chat & activity", |ui| {
            ui.checkbox(&mut self.settings.show_joins, "Show joins in chat");
            ui.checkbox(&mut self.settings.show_likes, "Show likes in chat");
            ui.checkbox(&mut self.settings.hearts, "Floating hearts");
            if self.workflow.filter.is_some() && ui.button("Show everyone's messages").clicked() {
                self.workflow.filter = None;
                self.reset_feed_position();
                ui.close();
            }
        });
        ui.collapsing("Appearance", |ui| {
            ui.add(egui::Slider::new(&mut self.settings.text_scale, 0.7..=1.8).text("Chat size"));
            ui.add(egui::Slider::new(&mut self.settings.tile_scale, 0.7..=1.8).text("Header size"));
            ui.checkbox(
                &mut self.settings.show_details,
                "Detailed graph & supporters",
            );
            if ui.small_button("Reset sizes").clicked() {
                self.settings.text_scale = 1.0;
                self.settings.tile_scale = 1.0;
            }
            ui.label(
                RichText::new("Ctrl + scroll also adjusts the size.")
                    .small()
                    .color(SUB),
            );
        });
        ui.collapsing("Gift celebrations", |ui| {
            let mut enabled = self.settings.big_gift > 0;
            if ui.checkbox(&mut enabled, "Show gift spotlights").changed() {
                self.settings.big_gift = if enabled {
                    ChatSettings::default().big_gift
                } else {
                    0
                };
                if !enabled {
                    self.clear_celebrations();
                }
            }
            if enabled {
                ui.horizontal(|ui| {
                    ui.label("From");
                    ui.add(
                        egui::DragValue::new(&mut self.settings.big_gift)
                            .range(1..=50_000)
                            .speed(5),
                    );
                    ui.label("diamonds");
                });
                ui.add(
                    egui::Slider::new(&mut self.settings.spotlight_secs, 3..=20).text("Seconds"),
                );
                ui.label(
                    RichText::new("Busy queues use shorter celebrations.")
                        .small()
                        .color(SUB),
                );
            }
            if !self.big.is_empty() && ui.button("Skip all celebrations").clicked() {
                self.clear_celebrations();
                ui.close();
            }
            if !self.thanks.is_empty() && ui.button("Clear thank-you list").clicked() {
                self.thanks.clear();
                self.clear_celebrations();
                ui.close();
            }
        });
        ui.collapsing("Estimated earnings", |ui| {
            ui.checkbox(&mut self.settings.show_usd, "Show estimate");
            ui.horizontal(|ui| {
                ui.label("USD per diamond");
                ui.add(
                    egui::DragValue::new(&mut self.settings.usd_per_diamond)
                        .range(0.0..=0.05)
                        .speed(0.0001)
                        .max_decimals(4),
                );
            });
            ui.label(
                RichText::new("A local estimate using your rate, not a confirmed payout.")
                    .small()
                    .color(SUB),
            );
        });
        ui.collapsing("Repost reminder", |ui| {
            ui.checkbox(&mut self.settings.repost_reminder, "Remind me to repost");
            if self.settings.repost_reminder {
                ui.add(
                    egui::Slider::new(&mut self.settings.repost_delay_min, 5..=30).text("Minutes"),
                );
                if self.state == State::Live {
                    self.repost_ui(ui);
                }
            }
        });
        if self.room.is_some() {
            ui.separator();
            if action(ui, "Disconnect from this LIVE", PINK) {
                *act = Some(Act::Disconnect);
                ui.close();
            }
        }
    }
}
