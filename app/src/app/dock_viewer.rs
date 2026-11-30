use super::*;

pub(super) struct DockViewer<'a> {
    pub(super) app: &'a mut FerrousApp,
    /// Each dock's panel-mate at the start of the frame.
    pub(super) mates: std::collections::HashMap<crate::layout::Dock, crate::layout::Dock>,
    pub(super) closed: Vec<(crate::layout::Dock, Option<crate::layout::Dock>)>,
    pub(super) locked: bool,
    /// Docks alone in their tile: drawn with a corner title instead of a tab bar.
    pub(super) solo: std::collections::HashSet<crate::layout::Dock>,
    /// Docks closed from a corner title this frame (closed after the dock area is drawn).
    pub(super) close: Vec<crate::layout::Dock>,
}

impl DockViewer<'_> {
    /// The title of a dock alone in its tile: small, in the strip that is also its drag handle,
    /// with a ✕ while the pointer is over the tile (if it may be closed).
    fn corner_title(&mut self, ui: &mut egui::Ui, tab: &mut crate::layout::Dock) {
        use egui_stack::TabViewer as _;
        let title = self.title(tab).text().to_string();
        let (row, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), CORNER_TITLE_H), Sense::hover());
        // On a near-solid chip, so it reads on every theme (glass themes put the tile over bright glows).
        let galley = ui.painter().layout_no_wrap(title, egui::FontId::proportional(11.0), theme::muted());
        let text_pos = row.left_center() + Vec2::new(5.0, -galley.size().y / 2.0);
        let chip = Rect::from_min_size(text_pos, galley.size()).expand2(Vec2::new(4.0, 1.0));
        ui.painter().rect_filled(chip, 3, theme::panel().gamma_multiply(0.9));
        ui.painter().galley(text_pos, galley, theme::muted());
        let tile = ui.max_rect().union(row);
        if self.is_closeable(tab) && ui.rect_contains_pointer(tile) {
            // Its own layer above the tile: the drag handle under it would otherwise take the click.
            let pos = row.right_top() - Vec2::new(20.0, 0.0);
            let clicked = egui::Area::new(egui::Id::new(("dock_close", tab.id(), ui.id())))
                .order(egui::Order::Middle)
                .fixed_pos(pos)
                .show(ui.ctx(), |ui| {
                    ui.add_sized([18.0, CORNER_TITLE_H], egui::Button::new(RichText::new("✕").size(10.0).color(theme::muted())).frame(false))
                        .on_hover_text("Close")
                })
                .inner
                .clicked();
            if clicked {
                self.closed.push((*tab, self.mates.get(tab).copied()));
                self.close.push(*tab);
            }
        }
    }
}

/// Height of a corner title (see `DockViewer::corner_title`): also the hidden tab bar's drag strip.
pub const CORNER_TITLE_H: f32 = 16.0;

impl egui_stack::TabViewer for DockViewer<'_> {
    type Tab = crate::layout::Dock;

    fn id(&mut self, tab: &mut Self::Tab) -> egui::Id {
        egui::Id::new(("dock", tab.id()))
    }

    fn title(&mut self, tab: &mut Self::Tab) -> egui::WidgetText {
        use crate::layout::Dock;
        match tab {
            Dock::Preview if self.app.studio_mode => "Preview  ·  Program".into(),
            Dock::Properties => match self.app.selected.and_then(|id| self.app.item_mut(id).map(|i| i.source.kind_label().to_string())) {
                Some(kind) => format!("Properties · {kind}").into(),
                None => "Properties".into(),
            },
            Dock::Vertical => match self.app.vertical_size() {
                Some((w, h)) => format!("Vertical Canvas · {}×{}", w as u32, h as u32).into(),
                None => "Vertical Canvas".into(),
            },
            Dock::Custom(id) => match self.app.settings.ui.custom_docks.iter().find(|c| c.id == *id) {
                Some(c) => c.name.clone().into(),
                None => "Custom Dock".into(),
            },
            d => d.title().into(),
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, tab: &mut Self::Tab) {
        // The weather lands on whatever panel this is, the video preview included.
        fx::note_panel(ui.max_rect().expand(8.0));
        if self.solo.contains(tab) {
            self.corner_title(ui, tab);
        }
        if let crate::layout::Dock::Custom(id) = *tab {
            self.app.custom_dock(ui, id);
        } else if tab.is_canvas() {
            self.app.canvas_dock(ui, *tab);
        } else {
            theme::in_dock(|| self.app.dock_contents(ui, *tab));
        }
    }

    fn is_closeable(&self, tab: &Self::Tab) -> bool {
        self.app.layout.can_close(*tab) && !self.locked
    }

    fn on_close(&mut self, tab: &mut Self::Tab) -> egui_stack::tab_viewer::OnCloseResponse {
        if !self.app.layout.can_close(*tab) {
            return egui_stack::tab_viewer::OnCloseResponse::Ignore;
        }
        self.closed.push((*tab, self.mates.get(tab).copied()));
        egui_stack::tab_viewer::OnCloseResponse::Close
    }

    fn scroll_bars(&self, tab: &Self::Tab) -> [bool; 2] {
        if tab.is_canvas() {
            [false, false]
        } else {
            [false, true]
        }
    }
}
