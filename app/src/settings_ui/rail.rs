//! Settings navigation rail.
//!
//! This module handles settings navigation rail.

// Moved verbatim from settings_ui.rs (APP-SPLIT-PLAN-2, commit 1).
use super::*;

/// One page in the list at the left: its icon on a tile of its own colour, its name, and how many
/// changes are waiting on it.
pub(super) fn rail_item(
    ui: &mut egui::Ui,
    label: &str,
    (icon, hue): (crate::icons::Icon, egui::Color32),
    selected: bool,
    badge: usize,
    highlighted: bool,
) -> (egui::Response, bool) {
    let (rect, response) = ui.allocate_exact_size(
        egui::vec2(ui.available_width(), RAIL_ROW_H),
        egui::Sense::click(),
    );
    response.widget_info(|| egui::WidgetInfo::selected(egui::Role::Tab, true, selected, label));
    let radius = theme::radius_control();
    let p = ui.painter();
    if selected {
        p.rect_filled(rect, radius, theme::selected_fill());
        theme::raise(p, rect, radius);
    } else if response.is_pointer_button_down_on() {
        p.rect_filled(rect, radius, theme::pressed_fill());
    } else {
        let fill = theme::card_fill().gamma_multiply(crate::kit::lit(ui, &response));
        p.rect_filled(rect, radius, fill);
    }
    if response.has_focus() || highlighted {
        p.rect_stroke(rect, radius, theme::focus_ring(), egui::StrokeKind::Inside);
    }
    let y = rect.center().y;
    let tile =
        egui::Rect::from_center_size(egui::pos2(rect.left() + 23.0, y), egui::vec2(26.0, 26.0));
    crate::icons::tile(p, tile, icon, hue);
    let font = if selected {
        theme::font_display(theme::TYPE_BODY)
    } else {
        theme::font_ui(theme::TYPE_BODY)
    };
    p.text(
        egui::pos2(tile.right() + 12.0, y),
        egui::Align2::LEFT_CENTER,
        label,
        font,
        theme::text(),
    );
    if badge > 0 {
        let g = p.layout_no_wrap(
            badge.to_string(),
            theme::font_display(theme::TYPE_MICRO),
            theme::warn(),
        );
        let size = egui::vec2((g.size().x + 12.0).max(20.0), 20.0);
        let pill =
            egui::Rect::from_center_size(egui::pos2(rect.right() - 10.0 - size.x / 2.0, y), size);
        p.rect_filled(pill, 10.0, theme::tint(theme::warn(), 0.2));
        p.galley(pill.center() - g.size() / 2.0, g, theme::warn());
    }
    if response.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    let activated = response.has_focus()
        && ui.input(|i| i.key_pressed(egui::Key::Enter) || i.key_pressed(egui::Key::Space));
    let clicked = response.clicked() || activated;
    (response, clicked)
}

impl SettingsWindow {
    /// The page's name and what it is for.
    pub(super) fn page_header(&mut self, ui: &mut egui::Ui) {
        ui.label(
            RichText::new(self.tab.label())
                .font(theme::font_display(theme::TYPE_FIGURE))
                .color(theme::text()),
        );
        ui.add_space(-2.0);
        ui.label(
            RichText::new(self.tab.subtitle())
                .font(theme::font_ui(theme::TYPE_BODY))
                .color(theme::muted()),
        );
    }
}

#[cfg(test)]
mod navigation_tests {
    use super::*;

    fn rail_tabs() -> Vec<Tab> {
        TAB_ORDER.to_vec()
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
}
