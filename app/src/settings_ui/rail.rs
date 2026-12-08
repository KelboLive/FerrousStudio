// Moved verbatim from settings_ui.rs (APP-SPLIT-PLAN-2, commit 1).
use super::*;

/// One rail row: a decorative icon in the fixed 20 pt column, the label left-aligned on
/// [`RAIL_LABEL_X`], and an optional pending-changes count on the right. Selected uses the same
/// language as a dock row (`selected_fill()` plus the 2 pt left rail). The icon is painted, never a
/// widget, so the label is the whole accessible name.
pub(super) fn rail_item(
    ui: &mut egui::Ui,
    label: &str,
    icon: theme::SettingsIcon,
    selected: bool,
    badge: usize,
    highlighted: bool,
) -> (egui::Response, bool) {
    let font = theme::font_ui(theme::TYPE_BODY);
    let (rect, response) = ui.allocate_exact_size(
        egui::vec2(RAIL_W, theme::control_height()),
        egui::Sense::click(),
    );
    response.widget_info(|| egui::WidgetInfo::selected(egui::Role::Tab, true, selected, label));
    let radius = egui::CornerRadius::same(theme::radius_control() as u8);
    let p = ui.painter();
    if selected {
        p.rect_filled(rect, radius, theme::selected_fill());
        theme::selection_rail(p, rect, theme::radius_control(), theme::accent());
    } else if response.hovered() || response.is_pointer_button_down_on() {
        p.rect_filled(
            rect,
            radius,
            if response.is_pointer_button_down_on() {
                theme::pressed_fill()
            } else {
                theme::hover_fill()
            },
        );
    }
    if response.has_focus() {
        p.rect_stroke(rect, radius, theme::focus_ring(), egui::StrokeKind::Inside);
    }
    if highlighted {
        p.rect_stroke(
            rect.expand(2.0),
            radius,
            theme::focus_ring(),
            egui::StrokeKind::Inside,
        );
    }
    let icon_rect = egui::Rect::from_min_size(
        egui::pos2(
            rect.left() + RAIL_INSET,
            rect.center().y - RAIL_ICON_W / 2.0,
        ),
        egui::vec2(RAIL_ICON_W, RAIL_ICON_W),
    );
    theme::paint_settings_icon(
        p,
        icon_rect,
        icon,
        if selected {
            theme::accent()
        } else {
            theme::muted()
        },
        1.7,
    );
    let baseline = theme::ink_baseline_in(ui, rect, &font);
    p.text(
        egui::pos2(rect.left() + RAIL_LABEL_X, baseline),
        egui::Align2::LEFT_BOTTOM,
        label,
        theme::font_ui(theme::TYPE_BODY),
        if selected {
            theme::text()
        } else {
            theme::muted()
        },
    );
    if badge > 0 {
        let badge_text = badge.to_string();
        let badge_font = theme::font_mono(theme::TYPE_MICRO);
        let galley = p.layout_no_wrap(badge_text.clone(), badge_font.clone(), theme::muted());
        let pill = egui::Rect::from_min_size(
            egui::pos2(
                rect.right() - RAIL_INSET - (galley.size().x + theme::SPACE_S * 1.5),
                rect.center().y - LINE_H / 2.0,
            ),
            egui::vec2(galley.size().x + theme::SPACE_S * 1.5, LINE_H),
        );
        p.rect_filled(
            pill,
            egui::CornerRadius::same((LINE_H / 2.0) as u8),
            theme::surface(),
        );
        p.text(
            pill.center(),
            egui::Align2::CENTER_CENTER,
            badge_text,
            badge_font,
            theme::muted(),
        );
    }
    if response.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    let activated = response.has_focus()
        && ui.input(|i| i.key_pressed(egui::Key::Enter) || i.key_pressed(egui::Key::Space));
    let clicked = response.clicked() || activated;
    (response, clicked)
}

/// One sub-nav item: left-aligned label, a 2 pt accent underline on the active one, and the same
/// hover/focus states as a rail row. Sub-nav is the second and last level: a page never gets a
/// third.
pub(super) fn subnav_item(
    ui: &mut egui::Ui,
    label: &str,
    selected: bool,
) -> (egui::Response, bool) {
    let font = theme::font_ui(theme::TYPE_BODY);
    let galley = ui
        .painter()
        .layout_no_wrap(label.to_owned(), font.clone(), theme::text());
    let width = galley.size().x + theme::SPACE_M * 2.0;
    let (rect, response) = ui.allocate_exact_size(
        egui::vec2(width, theme::control_height()),
        egui::Sense::click(),
    );
    response.widget_info(|| egui::WidgetInfo::selected(egui::Role::Tab, true, selected, label));
    let radius = egui::CornerRadius::same(theme::radius_control() as u8);
    let p = ui.painter();
    if selected {
        let rail = egui::Rect::from_min_max(
            egui::pos2(
                rect.left() + theme::SPACE_M,
                rect.bottom() - theme::SELECTED_RAIL,
            ),
            egui::pos2(rect.right() - theme::SPACE_M, rect.bottom()),
        );
        p.rect_filled(rail, egui::CornerRadius::same(1), theme::accent());
    } else if response.hovered() || response.is_pointer_button_down_on() {
        p.rect_filled(
            rect,
            radius,
            if response.is_pointer_button_down_on() {
                theme::pressed_fill()
            } else {
                theme::hover_fill()
            },
        );
    }
    if response.has_focus() {
        p.rect_stroke(rect, radius, theme::focus_ring(), egui::StrokeKind::Inside);
    }
    let baseline = theme::ink_baseline_in(ui, rect, &font);
    p.text(
        egui::pos2(rect.left() + theme::SPACE_M, baseline),
        egui::Align2::LEFT_BOTTOM,
        label,
        font,
        if selected {
            theme::text()
        } else {
            theme::muted()
        },
    );
    if response.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    let activated = response.has_focus()
        && ui.input(|i| i.key_pressed(egui::Key::Enter) || i.key_pressed(egui::Key::Space));
    let clicked = response.clicked() || activated;
    (response, clicked)
}

impl SettingsWindow {
    /// The page's title, one-line subtitle, and its sub-nav where the page declares sections.
    /// The sub-nav is sticky: it is drawn before the scrolling body and never scrolls away.
    pub(super) fn page_header(&mut self, ui: &mut egui::Ui) {
        let tab = self.tab;
        ui.label(
            RichText::new(tab.label())
                .font(theme::font_display(theme::TYPE_DIALOG))
                .color(theme::text()),
        );
        ui.add_space(2.0);
        ui.label(
            RichText::new(tab.subtitle())
                .font(theme::font_ui(theme::TYPE_MICRO))
                .color(theme::muted()),
        );
        let sections = tab.sections();
        if sections.is_empty() {
            return;
        }
        if self.sub >= sections.len() {
            self.sub = 0;
        }
        // Left/Right move between the sections, except while a text field owns the keyboard (the
        // search box, a server URL, custom arguments).
        if !ui.ctx().egui_wants_keyboard_input() {
            let mut next = None;
            if ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowRight)) {
                next = Some((self.sub + 1) % sections.len());
            }
            if ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowLeft)) {
                next = Some((self.sub + sections.len() - 1) % sections.len());
            }
            if let Some(next) = next {
                self.sub = next;
            }
        }
        ui.add_space(theme::SPACE_XS);
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = theme::SPACE_XS;
            for (index, label) in sections.iter().enumerate() {
                let (_, clicked) = subnav_item(ui, label, self.sub == index);
                if clicked {
                    self.sub = index;
                }
            }
        });
    }
}
