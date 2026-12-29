//! Web dock (browser source) management.
//!
//! This module handles web dock (browser source) management.

// Moved verbatim from app/mod.rs (APP-SPLIT-PLAN-2, commit 4).
use super::*;
use crate::icons::Icon;
use crate::kit;

impl FerrousApp {
    /// A custom browser dock. On Windows the live page (a WebView2 child
    /// window) is placed over this rect after the frame is drawn; what's
    /// painted here shows while it loads, or while something covers it.
    pub(super) fn custom_dock(&mut self, ui: &mut egui::Ui, id: u32) {
        let whole = ui.available_rect_before_wrap();
        let Some(cfg) = self
            .settings
            .ui
            .custom_docks
            .iter()
            .find(|c| c.id == id)
            .cloned()
        else {
            kit::empty(
                ui,
                Icon::Browser,
                theme::hue::cyan(),
                "This dock was removed",
                "Close it, or add another page under Docks, Custom browser docks.",
                None,
            );
            return;
        };
        let url = crate::webdock::normalize_url(&cfg.url);
        let error = self.webdocks.error(id).map(str::to_string);
        if url.is_empty() {
            let text = "Any web page can be a dock: song requests, a chat, alerts.";
            if kit::empty(
                ui,
                Icon::Browser,
                theme::hue::cyan(),
                "No address yet",
                text,
                Some("Choose a page"),
            ) {
                self.dock_editor = Some(self.settings.ui.custom_docks.clone());
            }
            return;
        }
        // Where the page is, and two things to do with it.
        let (bar, _) = ui.allocate_exact_size(
            Vec2::new(ui.available_width(), kit::FIELD_H),
            egui::Sense::hover(),
        );
        let mut end = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(bar)
                .layout(Layout::right_to_left(Align::Center)),
        );
        if kit::icon_button(&mut end, Icon::External, "Open in your browser").clicked() {
            crate::webdock::open_external(&url);
        }
        let reload = kit::icon_button(&mut end, Icon::Redo, "Load the page again").clicked();
        let place = bar.with_max_x(end.min_rect().left() - 8.0);
        let p = ui.painter();
        p.rect_filled(place, theme::radius_control(), theme::well());
        let safe = url.starts_with("https://");
        let icon = Rect::from_center_size(
            egui::pos2(place.left() + 19.0, place.center().y),
            Vec2::splat(15.0),
        );
        crate::icons::paint(
            p,
            icon,
            if safe { Icon::Lock } else { Icon::Browser },
            theme::muted(),
        );
        let short = url
            .split_once("://")
            .map_or(url.as_str(), |u| u.1)
            .trim_end_matches('/');
        kit::one_line(
            p,
            egui::pos2(place.left() + 34.0, place.center().y),
            short,
            theme::font_ui(theme::TYPE_BODY),
            theme::text(),
            place.width() - 44.0,
        );
        ui.interact(place, ui.id().with(("web_url", id)), egui::Sense::hover())
            .on_hover_text(&url);
        let rect = Rect::from_min_max(egui::pos2(whole.left(), bar.bottom() + 8.0), whole.max);
        ui.painter()
            .rect_filled(rect, theme::radius_control(), theme::bg());
        let mut under = ui.new_child(egui::UiBuilder::new().max_rect(rect));
        match &error {
            Some(e) => {
                kit::empty(
                    &mut under,
                    Icon::Warn,
                    theme::warn(),
                    "This page didn't open",
                    e,
                    None,
                );
            }
            None if cfg!(windows) => {
                kit::empty(
                    &mut under,
                    Icon::Browser,
                    theme::hue::cyan(),
                    "Loading",
                    short,
                    None,
                );
            }
            None => {
                kit::empty(
                    &mut under,
                    Icon::Browser,
                    theme::hue::cyan(),
                    &cfg.name,
                    "Live pages in docks need Windows.",
                    None,
                );
            }
        }
        ui.allocate_rect(rect, egui::Sense::hover());
        if reload {
            self.webdocks.reload(id);
        }
        self.web_frames.push(crate::webdock::WebFrame {
            id,
            url,
            rect: rect.intersect(ui.clip_rect()),
            layer: ui.layer_id(),
        });
    }
}
