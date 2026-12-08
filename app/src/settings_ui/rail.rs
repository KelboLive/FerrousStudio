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

#[cfg(test)]
mod navigation_tests {
    use super::*;

    fn rail_tabs() -> Vec<Tab> {
        RAIL.iter()
            .flat_map(|group| group.items.iter().copied())
            .collect()
    }

    /// The mapping test the redesign asked for: each old horizontal tab still has exactly one rail
    /// item. A rename or a removed item fails here instead of orphaning a page.
    #[test]
    fn every_old_tab_is_reachable_from_exactly_one_rail_item() {
        let items = rail_tabs();
        for old in OLD_TABS {
            assert_eq!(
                items.iter().filter(|tab| *tab == old).count(),
                1,
                "{old:?} is not reachable from the rail"
            );
        }
        // Every page in the order is in the rail too, and nothing appears twice.
        for tab in TAB_ORDER {
            assert_eq!(
                items.iter().filter(|item| *item == tab).count(),
                1,
                "{tab:?} must appear once"
            );
        }
        assert_eq!(items.len(), TAB_ORDER.len());
        assert_eq!(items.first(), Some(&Tab::Home));
    }

    /// The alignment contract: the rail width, its icon column, the form label column and the
    /// control column are named constants, and the label's x is derived from the icon column (no
    /// literal x at a call site).
    #[test]
    fn rail_and_form_columns_are_named_constants() {
        assert_eq!(RAIL_W, 240.0);
        assert_eq!(RAIL_ICON_W, theme::icon_column());
        // The 168 pt number is asserted once, in `theme`; here it is only the same token.
        assert_eq!(LABEL_W, theme::LABEL_W);
        assert_eq!(LINE_H, theme::line_height_micro());
        assert_eq!(CONTROL_X, LABEL_W + theme::SPACE_L);
        assert_eq!(RAIL_LABEL_X, RAIL_INSET + RAIL_ICON_W + ICON_LABEL_GAP);
        assert_eq!(ICON_LABEL_GAP, 8.0);
    }

    /// The one centring rule every button goes through. With or without an icon, the content group
    /// has equal margins, and an icon keeps exactly one fixed 8 pt gap before the label.
    #[test]
    fn button_content_is_centred_as_one_group() {
        let rect = egui::Rect::from_min_size(
            egui::pos2(10.0, 10.0),
            egui::vec2(140.0, theme::control_height()),
        );
        let text_w = 46.0;
        let (icon, label) = button_content_x(rect, true, text_w, RAIL_ICON_W, ICON_LABEL_GAP);
        let icon = icon.expect("an icon button has an icon left");
        assert!((label - (icon + RAIL_ICON_W + ICON_LABEL_GAP)).abs() < 0.01);
        let left_margin = icon - rect.left();
        let right_margin = rect.right() - (label + text_w);
        assert!(
            (left_margin - right_margin).abs() < 0.01,
            "icon + label group is off-centre: {left_margin} vs {right_margin}"
        );

        // No icon: the label alone is centred, by the same function.
        let (none, label) = button_content_x(rect, false, text_w, RAIL_ICON_W, ICON_LABEL_GAP);
        assert!(none.is_none());
        assert!(((label - rect.left()) - (rect.right() - (label + text_w))).abs() < 0.01);
    }

    /// The Home cards are built from the live draft and facts. Change a value and the card must
    /// change; a hard-coded example fails this.
    #[test]
    fn home_cards_read_the_live_settings() {
        let mut draft = Settings::default();
        draft.video.base_width = 2560;
        draft.video.base_height = 1440;
        draft.video.fps = 30;
        draft.stream.service = "YouTube".into();
        draft.stream.encoder.encoder = "hevc_nvenc".into();
        draft.stream.encoder.rate_control = RateControl::Cbr;
        draft.stream.encoder.bitrate_kbps = 9000;
        draft.record.format = RecordingFormat::Mov;
        draft.audio.desktop_device = Some("Speakers (Realtek)".into());
        draft.audio.mic_enabled = false;
        draft.ui.check_updates = false;
        draft.record.folder = std::path::PathBuf::from("D:\\Clips");
        let facts = HardwareFacts::unknown();
        let cards = home_cards(&draft, &facts);
        let row = |title: &str, label: &str| {
            cards
                .iter()
                .find(|card| card.title == title)
                .and_then(|card| card.rows.iter().find(|row| row.label == label))
                .map(|row| row.value.clone())
                .unwrap_or_else(|| panic!("{title} · {label} is missing"))
        };
        assert_eq!(row("Hardware", "GPU"), "Not probed yet");
        assert_eq!(row("Hardware", "Capability"), "Not measured yet");
        assert_eq!(row("Output", "Canvas"), "2560 × 1440 · 30 fps");
        assert!(row("Output", "Stream").contains("YouTube"));
        assert!(row("Output", "Recording").starts_with("MOV"));
        assert_eq!(row("Audio", "Desktop"), "Speakers (Realtek)");
        assert_eq!(row("Audio", "Microphone"), "Off");
        assert_eq!(row("Files & updates", "Updates"), "Manual only");
        assert_eq!(row("Files & updates", "Recordings"), "D:\\Clips");

        // The Canvas row follows the output mode: a vertical profile never shows the 16:9 size as
        // its canvas.
        let mut vertical = draft.clone();
        vertical.video.vertical = Some((1080, 1920));
        vertical.output = OutputMode::Vertical;
        let cards = home_cards(&vertical, &facts);
        let canvas = |cards: &[HomeCard]| {
            cards
                .iter()
                .find(|card| card.title == "Output")
                .and_then(|card| card.rows.iter().find(|row| row.label == "Canvas"))
                .map(|row| row.value.clone())
                .unwrap()
        };
        assert_eq!(canvas(&cards), "1080 × 1920 · 30 fps");
        vertical.output = OutputMode::Both;
        let cards = home_cards(&vertical, &facts);
        assert_eq!(canvas(&cards), "2560 × 1440 + 1080 × 1920 · 30 fps");
        vertical.output = OutputMode::Vertical;
        vertical.video.vertical = None;
        let cards = home_cards(&vertical, &facts);
        assert_eq!(canvas(&cards), "Vertical canvas off");

        // A known machine fills the hardware card from `HardwareFacts`, not from the draft.
        let facts = HardwareFacts {
            nvenc: true,
            adapter: "GPU: NVIDIA GeForce RTX 4070 Ti SUPER (Dx12)".into(),
            vendor: ferrous_core::GpuVendor::Nvidia,
        };
        let cards = home_cards(&Settings::recommended(&facts), &facts);
        let gpu = cards[0]
            .rows
            .iter()
            .find(|row| row.label == "GPU")
            .map(|row| row.value.clone())
            .unwrap();
        assert_eq!(gpu, "NVIDIA GeForce RTX 4070 Ti SUPER");
        assert!(row_of(&cards, "Hardware", "Capability").contains("Ok"));
        assert_eq!(row_of(&cards, "Hardware", "Encoder API"), "NVENC available");
    }

    fn row_of(cards: &[HomeCard], title: &str, label: &str) -> String {
        cards
            .iter()
            .find(|card| card.title == title)
            .and_then(|card| card.rows.iter().find(|row| row.label == label))
            .map(|row| row.value.clone())
            .unwrap_or_else(|| panic!("{title} · {label} is missing"))
    }

    /// Only the pages that declare real sections draw a sub-nav, and there are exactly two.
    #[test]
    fn subnav_only_appears_on_pages_that_declare_sections() {
        let declared: Vec<Tab> = TAB_ORDER
            .iter()
            .copied()
            .filter(|tab| !tab.sections().is_empty())
            .collect();
        assert_eq!(declared, vec![Tab::Recording, Tab::Video]);
        assert_eq!(
            Tab::Video.sections(),
            &["Canvas", "Output", "Compositor", "Performance"]
        );
        assert_eq!(
            Tab::Recording.sections(),
            &["Recording", "Stream", "Replay"]
        );
        for tab in [
            Tab::Home,
            Tab::General,
            Tab::Stream,
            Tab::Audio,
            Tab::Hotkeys,
            Tab::Link,
            Tab::Advanced,
        ] {
            assert!(tab.sections().is_empty(), "{tab:?} must not add a sub-nav");
        }
    }

    /// A search jump or a pending-row click must open the section that actually draws the control.
    #[test]
    fn a_jump_opens_the_section_that_holds_the_field() {
        assert_eq!(Tab::Video.section_for_path("video.base_width"), Some(0));
        assert_eq!(Tab::Video.section_for_path("video.output_width"), Some(1));
        assert_eq!(Tab::Video.section_for_path("video.renderer"), Some(2));
        assert_eq!(Tab::Video.section_for_path("video.gpu_preview"), Some(3));
        assert_eq!(Tab::Recording.section_for_path("record.folder"), Some(0));
        assert_eq!(
            Tab::Recording.section_for_path("record.encoder.encoder"),
            Some(1)
        );
        assert_eq!(Tab::Recording.section_for_path("replay.seconds"), Some(2));
        assert_eq!(Tab::General.section_for_path("ui.theme"), None);
    }
}
