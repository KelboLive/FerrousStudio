// Moved verbatim from app/mod.rs (APP-SPLIT-PLAN-2, commit 4).
use super::*;

impl FerrousApp {
    /// A custom browser dock. On Windows the live page (a WebView2 child
    /// window) is placed over this rect after the frame is drawn; what's
    /// painted here shows while it loads, or while something covers it.
    pub(super) fn custom_dock(&mut self, ui: &mut egui::Ui, id: u32) {
        let rect = ui.available_rect_before_wrap();
        ui.allocate_rect(rect, egui::Sense::hover());
        ui.painter().rect_filled(rect, 0.0, theme::bg());
        let Some(cfg) = self
            .settings
            .ui
            .custom_docks
            .iter()
            .find(|c| c.id == id)
            .cloned()
        else {
            ui.put(
                rect,
                egui::Label::new(RichText::new("This dock was removed.").color(theme::muted())),
            );
            return;
        };
        let url = crate::webdock::normalize_url(&cfg.url);
        let error = self.webdocks.error(id).map(str::to_string);
        ui.scope_builder(egui::UiBuilder::new().max_rect(rect.shrink(12.0)), |ui| {
            ui.vertical_centered(|ui| {
                ui.add_space((rect.height() / 2.0 - 50.0).max(0.0));
                if url.is_empty() {
                    ui.label(RichText::new("No address set").strong());
                    ui.label(
                        RichText::new("View → Docks → Custom Browser Docks…")
                            .small()
                            .color(theme::muted()),
                    );
                    return;
                }
                match &error {
                    Some(e) => {
                        ui.label(RichText::new(e).small().color(theme::warn()));
                    }
                    None if cfg!(windows) => {
                        ui.label(RichText::new("Loading…").color(theme::muted()));
                    }
                    None => {
                        ui.label(
                            RichText::new("Live pages in docks need Windows (WebView2).")
                                .small()
                                .color(theme::muted()),
                        );
                    }
                }
                ui.label(
                    RichText::new(&url)
                        .small()
                        .monospace()
                        .color(theme::muted()),
                );
                if (error.is_some() || cfg!(not(windows))) && ui.button("Open in browser").clicked()
                {
                    crate::webdock::open_external(&url);
                }
            });
        });
        self.web_frames.push(crate::webdock::WebFrame {
            id,
            url,
            rect: rect.intersect(ui.clip_rect()),
            layer: ui.layer_id(),
        });
    }
}
