//! Sources dock, source actions, the source menu and source creation.
//!
//! Split out of `app` (see `docs/APP-SPLIT-PLAN.md`); the bodies are unchanged.

// Child modules share the parent's imports and private helpers.
use super::scenes::Rename;
use super::*;

/// Choices in a source's right-click menu.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum SourceAction {
    /// Index into `add_source::Kind::BUILTIN`.
    AddSource(usize),
    Projector,
    Screenshot,
    SetColor(Option<[u8; 3]>),
    ScaleFilter(ferrous_core::ScaleFilter),
    Blend(ferrous_core::BlendMode),
    ShowTransition(Option<ferrous_core::ItemTransition>),
    HideTransition(Option<ferrous_core::ItemTransition>),
    ResizeOutput,
    Copy,
    PasteReference,
    PasteDuplicate,
    CopyFilters,
    PasteFilters,
    Properties,
    Filters,
    Rename,
    Duplicate,
    Remove,
    MoveUp,
    MoveDown,
    MoveTop,
    MoveBottom,
    ToggleVisible,
    ToggleLock,
    ToggleKeepRunning,
    ResetTransform,
    FitToScreen,
    StretchToScreen,
    CenterOnScreen,
    CenterHorizontally,
    CenterVertically,
    RotateCw,
    RotateCcw,
    ResetCrop,
}

/// What the source menu needs to know about the item and the clipboard.
#[derive(Clone, Copy)]
pub(super) struct MenuState {
    visible: bool,
    locked: bool,
    keep_running: bool,
    color: Option<[u8; 3]>,
    filter: ferrous_core::ScaleFilter,
    blend: ferrous_core::BlendMode,
    show: Option<ferrous_core::ItemTransition>,
    hide: Option<ferrous_core::ItemTransition>,
    can_paste: bool,
    can_paste_filters: bool,
    has_size: bool,
    /// There is a source above / below this one in the layer list.
    can_raise: bool,
    can_lower: bool,
}

/// Row colours offered by Set Color (OBS's presets).
const ROW_COLORS: [([u8; 3], &str); 8] = [
    ([255, 104, 104], "Red"),
    ([255, 176, 92], "Orange"),
    ([255, 226, 104], "Yellow"),
    ([120, 220, 120], "Green"),
    ([96, 200, 255], "Blue"),
    ([170, 128, 255], "Purple"),
    ([200, 200, 200], "Grey"),
    ([90, 90, 90], "Dark"),
];

/// A source's right-click menu (Sources list and canvas), in OBS's order.
pub(super) fn source_menu(ui: &mut egui::Ui, m: MenuState) -> Option<SourceAction> {
    use ferrous_core::{BlendMode, ItemTransition, ItemTransitionKind, ScaleFilter};
    let pick: std::cell::Cell<Option<SourceAction>> = std::cell::Cell::new(None);
    ui.set_min_width(230.0);
    let item = |ui: &mut egui::Ui, label: &str, a: SourceAction| {
        if ui.button(label).clicked() {
            pick.set(Some(a));
            ui.close();
        }
    };
    // Layer order is the thing people reach for most in this menu, so it is a
    // pair of buttons at the top rather than buried three levels down.
    ui.horizontal(|ui| {
        let half = (230.0 - ui.spacing().item_spacing.x) / 2.0;
        if ui
            .add_enabled(
                m.can_raise,
                egui::Button::new("↑ Raise").min_size(Vec2::new(half, 26.0)),
            )
            .on_hover_text("Moves this source one layer up, in front of the one above it.")
            .on_disabled_hover_text("This source is already at the top of the list.")
            .clicked()
        {
            pick.set(Some(SourceAction::MoveUp));
            ui.close();
        }
        if ui
            .add_enabled(
                m.can_lower,
                egui::Button::new("↓ Lower").min_size(Vec2::new(half, 26.0)),
            )
            .on_hover_text("Moves this source one layer down, behind the one below it.")
            .on_disabled_hover_text("This source is already at the bottom of the list.")
            .clicked()
        {
            pick.set(Some(SourceAction::MoveDown));
            ui.close();
        }
    });
    ui.separator();
    ui.menu_button("Add Source", |ui| {
        for (i, k) in crate::add_source::Kind::BUILTIN.iter().enumerate() {
            item(ui, &k.title(), SourceAction::AddSource(i));
        }
    });
    ui.menu_button("Open Source Projector", |ui| {
        item(ui, "Windowed", SourceAction::Projector);
        ui.label(
            RichText::new("Double-click the window for full screen on its monitor.")
                .small()
                .color(theme::muted()),
        );
    });
    item(ui, "Save Source Screenshot", SourceAction::Screenshot);
    ui.separator();
    ui.menu_button("Set Color", |ui| {
        ui.horizontal(|ui| {
            for (c, name) in ROW_COLORS {
                let col = Color32::from_rgb(c[0], c[1], c[2]);
                let b = egui::Button::new("")
                    .fill(col)
                    .min_size(Vec2::splat(20.0))
                    .corner_radius(4)
                    .selected(m.color == Some(c));
                if ui.add(b).on_hover_text(name).clicked() {
                    pick.set(Some(SourceAction::SetColor(Some(c))));
                    ui.close();
                }
            }
        });
        let mut custom = m.color.unwrap_or([255, 255, 255]);
        ui.horizontal(|ui| {
            ui.label("Custom");
            if ui.color_edit_button_srgb(&mut custom).changed() {
                pick.set(Some(SourceAction::SetColor(Some(custom))));
            }
        });
        if ui
            .add_enabled(m.color.is_some(), egui::Button::new("Reset"))
            .clicked()
        {
            pick.set(Some(SourceAction::SetColor(None)));
            ui.close();
        }
    });
    ui.menu_button("Scale Filtering", |ui| {
        for f in ScaleFilter::ALL {
            if ui.radio(m.filter == f, f.label()).clicked() {
                pick.set(Some(SourceAction::ScaleFilter(f)));
                ui.close();
            }
        }
    });
    ui.menu_button("Blending Mode", |ui| {
        for b in BlendMode::ALL {
            if ui.radio(m.blend == b, b.label()).clicked() {
                pick.set(Some(SourceAction::Blend(b)));
                ui.close();
            }
        }
    });
    let transition_menu =
        |ui: &mut egui::Ui,
         title: &str,
         cur: Option<ItemTransition>,
         make: fn(Option<ItemTransition>) -> SourceAction| {
            ui.menu_button(title, |ui| {
                if ui.radio(cur.is_none(), "None (cut)").clicked() {
                    pick.set(Some(make(None)));
                    ui.close();
                }
                let ms = cur.map(|t| t.ms).unwrap_or(500);
                for k in ItemTransitionKind::ALL {
                    if ui
                        .radio(cur.is_some_and(|t| t.kind == k), k.label())
                        .clicked()
                    {
                        pick.set(Some(make(Some(ItemTransition { kind: k, ms }))));
                        ui.close();
                    }
                }
                ui.separator();
                ui.add_enabled_ui(cur.is_some(), |ui| {
                    ui.label(RichText::new("Duration").small().color(theme::muted()));
                    ui.horizontal(|ui| {
                        for d in [250u32, 500, 800, 1200] {
                            if ui
                                .selectable_label(cur.is_some_and(|t| t.ms == d), format!("{d} ms"))
                                .clicked()
                            {
                                if let Some(t) = cur {
                                    pick.set(Some(make(Some(ItemTransition { ms: d, ..t }))));
                                }
                                ui.close();
                            }
                        }
                    });
                });
            });
        };
    transition_menu(ui, "Show Transition", m.show, SourceAction::ShowTransition);
    transition_menu(ui, "Hide Transition", m.hide, SourceAction::HideTransition);
    ui.separator();
    if ui
        .add_enabled(m.has_size, egui::Button::new("Resize output (source size)"))
        .on_hover_text("Sets the canvas to this source's size.")
        .clicked()
    {
        pick.set(Some(SourceAction::ResizeOutput));
        ui.close();
    }
    ui.separator();
    ui.menu_button("Order", |ui| {
        item(ui, "Bring to Front", SourceAction::MoveTop);
        item(ui, "Move Up", SourceAction::MoveUp);
        item(ui, "Move Down", SourceAction::MoveDown);
        item(ui, "Send to Back", SourceAction::MoveBottom);
    });
    ui.menu_button("Transform", |ui| {
        item(ui, "Fit to Screen", SourceAction::FitToScreen);
        item(ui, "Stretch to Screen", SourceAction::StretchToScreen);
        item(ui, "Center on Screen", SourceAction::CenterOnScreen);
        item(ui, "Center Horizontally", SourceAction::CenterHorizontally);
        item(ui, "Center Vertically", SourceAction::CenterVertically);
        ui.separator();
        item(ui, "Rotate 90° Clockwise", SourceAction::RotateCw);
        item(ui, "Rotate 90° Counter-clockwise", SourceAction::RotateCcw);
        ui.separator();
        item(ui, "Remove Crop", SourceAction::ResetCrop);
        item(ui, "Reset Transform", SourceAction::ResetTransform);
    });
    ui.separator();
    item(
        ui,
        "Copy                         Ctrl+C",
        SourceAction::Copy,
    );
    let maybe = |ui: &mut egui::Ui, on: bool, label: &str, a: SourceAction| {
        if ui.add_enabled(on, egui::Button::new(label)).clicked() {
            pick.set(Some(a));
            ui.close();
        }
    };
    maybe(
        ui,
        m.can_paste,
        "Paste (Reference)     Ctrl+V",
        SourceAction::PasteReference,
    );
    maybe(
        ui,
        m.can_paste,
        "Paste (Duplicate)",
        SourceAction::PasteDuplicate,
    );
    ui.separator();
    maybe(ui, true, "Copy Filters", SourceAction::CopyFilters);
    maybe(
        ui,
        m.can_paste_filters,
        "Paste Filters",
        SourceAction::PasteFilters,
    );
    ui.separator();
    maybe(
        ui,
        true,
        if m.visible { "Hide" } else { "Show" },
        SourceAction::ToggleVisible,
    );
    maybe(
        ui,
        true,
        if m.locked { "Unlock" } else { "Lock" },
        SourceAction::ToggleLock,
    );
    maybe(ui, true, "Duplicate (as a clone)", SourceAction::Duplicate);
    maybe(
        ui,
        true,
        if m.keep_running {
            "Allow to sleep when hidden"
        } else {
            "Keep running when hidden"
        },
        SourceAction::ToggleKeepRunning,
    );
    ui.separator();
    if ui
        .button(RichText::new("Remove                          Del").color(theme::live()))
        .clicked()
    {
        pick.set(Some(SourceAction::Remove));
        ui.close();
    }
    maybe(
        ui,
        true,
        "Rename…                        F2",
        SourceAction::Rename,
    );
    ui.separator();
    maybe(ui, true, "Filters", SourceAction::Filters);
    maybe(ui, true, "Properties", SourceAction::Properties);
    pick.get()
}

/// The one grid a source row draws on: an optional error-marker gutter, the name block, and the two
/// fixed icon slots at the right edge.
///
/// The slots are sized from the compact row height and laid out **from the right edge**, so a long
/// name, a `(hidden)` suffix or the error marker cannot move them. The lock's slot is reserved even
/// when no lock icon is shown (the eye is the slot before it), and the marker has its own gutter
/// inside the row's text inset, before the name.
#[derive(Clone, Copy, Debug, PartialEq)]
struct SourceRowLayout {
    /// The error marker's `icon_column()` gutter; `None` on a healthy row. The name starts one
    /// `SPACE_S` after it.
    marker: Option<egui::Rect>,
    /// Where the name draws, ellipsised before the eye slot.
    name: egui::Rect,
    /// The eye's slot: one `slot` in from the row's text inset.
    eye: egui::Rect,
    /// The lock's slot, the rightmost; reserved whether or not the lock is shown.
    lock: egui::Rect,
}

/// Lay out one source row at `row` with fixed icon `slot` (24 pt, the compact control height).
/// `errored` only selects the marker gutter and where the name starts; the two icon slots are
/// always the same two cells, which is what keeps the eye at one x down a list of mixed rows.
///
/// The 8 pt gaps are the global `item_spacing.x` (`theme::SPACE_S`) the row's right-to-left layout
/// used before this became explicit, so the eye and lock keep the x they had.
fn source_row_layout(row: egui::Rect, slot: f32, errored: bool) -> SourceRowLayout {
    let content = row.shrink2(Vec2::new(theme::SPACE_S, 0.0));
    let gap = theme::SPACE_S;
    let top = row.center().y - slot / 2.0;
    let lock = egui::Rect::from_min_size(
        egui::Pos2::new(content.right() - slot, top),
        Vec2::splat(slot),
    );
    let eye = egui::Rect::from_min_size(
        egui::Pos2::new(lock.left() - gap - slot, top),
        Vec2::splat(slot),
    );
    let (marker, name_left) = if errored {
        let gutter = theme::icon_column();
        let marker = egui::Rect::from_min_size(
            egui::Pos2::new(content.left(), top),
            Vec2::new(gutter, slot),
        );
        (Some(marker), marker.right() + gap)
    } else {
        (None, content.left())
    };
    let name = egui::Rect::from_min_max(
        egui::Pos2::new(name_left, content.top()),
        egui::Pos2::new(eye.left() - gap, content.bottom()),
    );
    SourceRowLayout {
        marker,
        name,
        eye,
        lock,
    }
}

/// The short text marker a failed source row shows in its fixed left gutter. One glyph, so it is
/// always visible (a long name can truncate a suffix) and it fits the `icon_column()` gutter; the
/// word is announced instead of the glyph.
const SOURCE_ERROR_MARKER: &str = "!";

/// The word a screen reader hears for [`SOURCE_ERROR_MARKER`], and the state word
/// [`source_row_name`] adds, so the warn tint is never the only cue.
const SOURCE_ERROR_WORD: &str = "error";

/// The accessible name of one source row: its name plus the state words the row shows, so "hidden"
/// and "failed" are not carried by colour alone. A healthy, visible row is just the name.
fn source_row_name(name: &str, hidden: bool, errored: bool) -> String {
    match (hidden, errored) {
        (false, false) => name.to_string(),
        (true, false) => format!("{name} (hidden)"),
        (false, true) => format!("{name} ({SOURCE_ERROR_WORD})"),
        (true, true) => format!("{name} (hidden, {SOURCE_ERROR_WORD})"),
    }
}

impl FerrousApp {
    /// The Sources dock's editing-canvas switch: it decides which canvas the eye and the source
    /// menu act on, and which canvas the Preview dock shows. It is not an output switch — that is
    /// the canvas header (or Settings → Stream), and this one can never contradict it: a canvas the
    /// mode cannot output (or that does not exist) is disabled and says why.
    fn canvas_edit_switch(&mut self, ui: &mut egui::Ui) {
        let picked = super::canvas_edit_switch_ui(
            ui,
            self.settings.output,
            self.vertical_size().is_some(),
            self.editing_vertical(),
        );
        if let Some(vertical) = picked {
            self.edit_vertical = vertical;
            // Switching is navigation, not a scene write: draw the other canvas this frame.
            ui.ctx().request_repaint();
        }
        ui.add_space(theme::SPACE_XS);
    }

    pub(super) fn sources_dock(&mut self, ui: &mut egui::Ui) {
        theme::card().show(ui, |ui| {
            ui.set_width(ui.available_width());
            widgets::dock_title(ui, "Sources");
            self.canvas_edit_switch(ui);
            ui.set_min_height(ui.available_height());
            let list_h = (ui.available_height() - widgets::TOOLBAR_HEIGHT).max(30.0);
            egui::ScrollArea::vertical()
                .id_salt("sources_list")
                .max_height(list_h)
                .min_scrolled_height(list_h)
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    let ids: Vec<u64> =
                        self.edit_scene().items.iter().rev().map(|i| i.id).collect();
                    if ids.is_empty() {
                        self.empty_sources(ui);
                    }
                    for (row_idx, id) in ids.iter().copied().enumerate() {
                        // The engine's reason a source failed to start (or was lost). Kept as the
                        // marker's hover so the row explains itself, not just "error".
                        let source_error = self.engine.source_info(id).and_then(|(_, e)| e);
                        let errored = source_error.is_some();
                        let selected = self.selected == Some(id);
                        let mut rename_done = None;
                        let mut toggle_vertical = None;
                        let mut toggle_eye = None;
                        let mut open_props = false;
                        let mut menu_action = None;
                        let vertical_on = self.vertical_size().is_some();
                        // The canvas this row's eye, "(hidden)" and menu act on. The other canvas
                        // is only used to tell the eye it is hidden there too.
                        let editing_vertical = self.editing_vertical();
                        let (clip_item, clip_filters) =
                            (self.clip_item.is_some(), self.clip_filters.is_some());
                        let has_size = self
                            .engine
                            .source_info(id)
                            .is_some_and(|((w, h), _)| w > 0 && h > 0);
                        let vertical_vis: Vec<(u64, bool)> = self
                            .edit_scene()
                            .vertical
                            .iter()
                            .map(|p| (p.item_id, p.visible))
                            .collect();
                        let cur = self.edit_index();
                        let rename = &mut self.rename;
                        let selected_slot = &mut self.selected;
                        let Some(item) = self.scenes.scenes[cur]
                            .items
                            .iter_mut()
                            .find(|i| i.id == id)
                        else {
                            continue;
                        };
                        // OBS-style row: name on the left, three fixed icon slots on the
                        // right (so they line up down the list whatever the name length
                        // or which toggles are showing), right-click for the source menu.
                        let row = ui
                            .allocate_space(Vec2::new(
                                ui.available_width(),
                                theme::control_height(),
                            ))
                            .1;
                        let resp =
                            ui.interact(row, egui::Id::new(("source_row", id)), Sense::click());
                        // Visibility is per canvas: the eye reads the canvas being edited, and the
                        // other canvas only dims it with a tooltip (one icon, two canvases).
                        let vertical_here =
                            vertical_vis.iter().find(|(i, _)| *i == id).map(|(_, v)| *v);
                        let vis_here = if editing_vertical {
                            vertical_here.unwrap_or(item.visible)
                        } else {
                            item.visible
                        };
                        let vis_other = if !vertical_on {
                            None
                        } else if editing_vertical {
                            Some(item.visible)
                        } else {
                            Some(vertical_here.unwrap_or(item.visible))
                        };
                        // A hidden source says so in words as well as in colour: the eye
                        // icon is the same shape on and off, so colour would be the only
                        // cue. A failed source likewise says "error" and shows the `!`
                        // marker; the accessible name carries both states.
                        let row_name = source_row_name(&item.name, !vis_here, errored);
                        resp.widget_info(|| {
                            egui::WidgetInfo::selected(
                                egui::Role::Button,
                                true,
                                selected,
                                &row_name,
                            )
                        });
                        let tint = item.color.map(|c| Color32::from_rgb(c[0], c[1], c[2]));
                        let radius = theme::radius_control();
                        {
                            let p = ui.painter();
                            if selected {
                                p.rect_filled(row, radius, theme::selected_fill());
                                theme::selection_rail(p, row, radius, theme::accent());
                            } else if resp.hovered() {
                                p.rect_filled(row, radius, theme::hover_fill());
                            } else if let Some(c) = tint {
                                p.rect_filled(row, radius, c.linear_multiply(0.18));
                            }
                            if resp.has_focus() {
                                p.rect_stroke(row, radius, theme::focus_ring(), StrokeKind::Inside);
                            }
                        }
                        if resp.clicked() || resp.secondary_clicked() {
                            *selected_slot = Some(id);
                        }
                        if resp.double_clicked() {
                            open_props = true;
                        }
                        // The rows are painted by hand, so keyboard activation is handled here: Enter
                        // selects and opens Properties, Space toggles visibility on the canvas being
                        // edited, and the arrows move between sources.
                        if resp.has_focus() {
                            if ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                                *selected_slot = Some(id);
                                open_props = true;
                            }
                            if ui.input(|i| i.key_pressed(egui::Key::Space)) {
                                *selected_slot = Some(id);
                                toggle_eye = Some(id);
                            }
                            let target = if ui.input_mut(|i| {
                                i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowUp)
                            }) {
                                row_idx.checked_sub(1)
                            } else if ui.input_mut(|i| {
                                i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowDown)
                            }) {
                                (row_idx + 1 < ids.len()).then_some(row_idx + 1)
                            } else {
                                None
                            };
                            if let Some(t) = target {
                                *selected_slot = Some(ids[t]);
                                ui.memory_mut(|m| {
                                    m.request_focus(egui::Id::new(("source_row", ids[t])))
                                });
                            }
                        }
                        // One explicit grid: an optional error-marker gutter, the name block, and
                        // the two fixed 24 pt slots at the right edge (left to right: eye, lock).
                        // The lock's slot is reserved even when hidden, so the eye sits at the
                        // same x in every row whatever the name length or state; per-canvas
                        // visibility is the eye's tooltip, not a second icon.
                        let slot = theme::control_height_compact();
                        let cols = source_row_layout(row, slot, errored);
                        let icon_at = |ui: &egui::Ui,
                                       rect: egui::Rect,
                                       key: (&'static str, u64),
                                       ic: Icon,
                                       on: bool,
                                       dim: bool,
                                       tip: &str|
                         -> bool {
                            let resp = ui.interact(rect, ui.id().with(key), Sense::click());
                            let radius = theme::radius_control();
                            let p = ui.painter();
                            if resp.hovered() {
                                p.rect_filled(rect, radius, theme::hover_fill());
                            }
                            let side = rect.width().min(rect.height()).min(14.0);
                            icons::paint(
                                p,
                                egui::Rect::from_center_size(rect.center(), Vec2::splat(side)),
                                ic,
                                if !on {
                                    theme::disabled(theme::muted())
                                } else if dim {
                                    // On here, hidden on the other canvas.
                                    theme::muted()
                                } else {
                                    theme::text()
                                },
                                1.7,
                            );
                            if resp.has_focus() {
                                p.rect_stroke(
                                    rect,
                                    radius,
                                    theme::focus_ring(),
                                    StrokeKind::Inside,
                                );
                            }
                            resp.widget_info(|| {
                                egui::WidgetInfo::selected(egui::Role::CheckBox, true, on, tip)
                            });
                            resp.on_hover_text(tip).clicked()
                        };
                        // The lock is the source's, not a canvas's: the model has one lock per
                        // item and it gates dragging on either canvas.
                        let row_active = selected || resp.hovered();
                        let lock_shown = row_active || item.locked;
                        if lock_shown
                            && icon_at(
                                ui,
                                cols.lock,
                                ("source_lock", id),
                                if item.locked {
                                    Icon::Lock
                                } else {
                                    Icon::Unlock
                                },
                                item.locked,
                                false,
                                "Lock position (both canvases)",
                            )
                        {
                            item.locked = !item.locked;
                        }
                        // One eye for the canvas being edited, dimmed when the source is hidden
                        // on the other one; the tooltip says which.
                        let other_name = if editing_vertical {
                            "Landscape"
                        } else {
                            "Vertical"
                        };
                        let eye_tip = match (vis_here, vis_other) {
                            (true, Some(false)) => {
                                format!("Visible here · hidden on {other_name}")
                            }
                            (false, Some(true)) => {
                                format!("Hidden here · visible on {other_name}")
                            }
                            (false, Some(false)) => "Hidden on both canvases".to_string(),
                            _ => "Show / hide".to_string(),
                        };
                        if icon_at(
                            ui,
                            cols.eye,
                            ("source_eye", id),
                            Icon::Eye,
                            vis_here,
                            vis_other == Some(false),
                            &eye_tip,
                        ) {
                            toggle_eye = Some(id);
                        }
                        // The non-colour cue for a failed source: a warn `!` in its fixed gutter,
                        // with the engine's reason on hover. The row's accessible name carries
                        // "(error)" too, so neither the marker nor the tint is the only cue.
                        if let Some(rect) = cols.marker {
                            ui.scope_builder(
                                egui::UiBuilder::new()
                                    .max_rect(rect)
                                    .layout(Layout::left_to_right(Align::Center)),
                                |ui| {
                                    let mark = ui.add(
                                        egui::Label::new(
                                            RichText::new(SOURCE_ERROR_MARKER)
                                                .font(theme::font_ui(theme::TYPE_MICRO))
                                                .color(theme::warn()),
                                        )
                                        .selectable(false),
                                    );
                                    // The glyph is the cue; the word is what is announced.
                                    mark.widget_info(|| {
                                        egui::WidgetInfo::labeled(
                                            egui::Role::Label,
                                            true,
                                            SOURCE_ERROR_WORD,
                                        )
                                    });
                                    if let Some(error) = source_error.as_deref() {
                                        mark.on_hover_text(error);
                                    }
                                },
                            );
                        }
                        ui.scope_builder(
                            egui::UiBuilder::new()
                                .max_rect(cols.name)
                                .layout(Layout::left_to_right(Align::Center)),
                            |ui| {
                                if let Some(Rename::Item(rid, buf)) = rename {
                                    if *rid == id {
                                        let r = ui.add(
                                            egui::TextEdit::singleline(buf)
                                                .desired_width(ui.available_width()),
                                        );
                                        if !r.has_focus() && !r.lost_focus() {
                                            r.request_focus();
                                        }
                                        if r.lost_focus() {
                                            let cancelled =
                                                ui.input(|i| i.key_pressed(egui::Key::Escape));
                                            rename_done = Some(if cancelled {
                                                String::new()
                                            } else {
                                                buf.trim().to_string()
                                            });
                                        }
                                        return;
                                    }
                                }
                                let mut text = RichText::new(&row_name);
                                if !vis_here {
                                    text = text.color(theme::muted());
                                }
                                if errored {
                                    text = text.color(theme::warn());
                                }
                                ui.add(
                                    egui::Label::new(text.font(theme::font_ui(theme::TYPE_BODY)))
                                        .truncate()
                                        .selectable(false),
                                );
                            },
                        );
                        let state = MenuState {
                            visible: vis_here,
                            locked: item.locked,
                            keep_running: item.keep_running,
                            color: item.color,
                            filter: item.transform.scale_filter,
                            blend: item.transform.blend,
                            show: item.show_transition,
                            hide: item.hide_transition,
                            can_paste: clip_item,
                            can_paste_filters: clip_filters,
                            has_size,
                            can_raise: row_idx > 0,
                            can_lower: row_idx + 1 < ids.len(),
                        };
                        resp.context_menu(|ui| menu_action = source_menu(ui, state));
                        if toggle_vertical.is_none() {
                            toggle_vertical = toggle_eye.filter(|_| editing_vertical);
                        }
                        let edit_scene = self.edit_index();
                        if let Some(id) = toggle_vertical {
                            let vertical = self.vertical_size().map(|(w, h)| (w as u32, h as u32));
                            let (mw, mh) = self.canvas_size();
                            super::toggle_source_visibility(
                                &mut self.scenes,
                                edit_scene,
                                id,
                                true,
                                vertical,
                                (mw as u32, mh as u32),
                            );
                        } else if let Some(id) = toggle_eye {
                            // Landscape: the item's own visible flag, as before.
                            let (mw, mh) = self.canvas_size();
                            super::toggle_source_visibility(
                                &mut self.scenes,
                                edit_scene,
                                id,
                                false,
                                None,
                                (mw as u32, mh as u32),
                            );
                        }
                        if let Some(name) = rename_done {
                            if !name.is_empty() {
                                if let Some(item) = self.item_mut(id) {
                                    item.name = name;
                                }
                            }
                            self.rename = None;
                        }
                        if open_props {
                            menu_action = Some(SourceAction::Properties);
                        }
                        if let Some(a) = menu_action {
                            // Transform commands apply to the canvas the list is editing.
                            self.source_action(id, a, editing_vertical);
                        }
                    }
                    // OBS's keys: F2 renames, Del removes, Ctrl+C / Ctrl+V copy and paste (as a reference).
                    if self.rename.is_none() && !ui.ctx().egui_wants_keyboard_input() {
                        let (f2, del, copy, paste) = ui.input(|i| {
                            (
                                i.key_pressed(egui::Key::F2),
                                i.key_pressed(egui::Key::Delete),
                                i.events.iter().any(|e| matches!(e, egui::Event::Copy)),
                                i.events.iter().any(|e| matches!(e, egui::Event::Paste(_))),
                            )
                        });
                        if let Some(id) = self.selected {
                            if f2 {
                                self.source_action(id, SourceAction::Rename, false);
                            } else if del {
                                self.source_action(id, SourceAction::Remove, false);
                            } else if copy {
                                self.source_action(id, SourceAction::Copy, false);
                            }
                        }
                        if paste && self.clip_item.is_some() {
                            let id = self.selected.unwrap_or(0);
                            self.source_action(id, SourceAction::PasteReference, false);
                        }
                    }
                });
            let sel = self.selected;
            let (can_undo, can_redo) = (self.history.can_undo(), self.history.can_redo());
            widgets::toolbar(ui, 6, |ui, tb| {
                if tb.icon(ui, Icon::Plus, "Add a source", true).clicked() {
                    self.open_add_source();
                }
                if tb
                    .icon(ui, Icon::Minus, "Remove source", sel.is_some())
                    .clicked()
                {
                    if let Some(id) = sel {
                        self.source_action(id, SourceAction::Remove, false);
                    }
                }
                if tb
                    .icon(ui, Icon::ArrowUp, "Move up", sel.is_some())
                    .clicked()
                {
                    self.move_selected(1);
                }
                if tb
                    .icon(ui, Icon::ArrowDown, "Move down", sel.is_some())
                    .clicked()
                {
                    self.move_selected(-1);
                }
                if tb.button(ui, "↶", "Undo (Ctrl+Z)", can_undo).clicked() {
                    self.undo_edit();
                }
                if tb
                    .button(ui, "↷", "Redo (Ctrl+Shift+Z)", can_redo)
                    .clicked()
                {
                    self.redo_edit();
                }
            });
        });
    }

    /// A new source of `kind` with sensible defaults. `None` if the user
    /// cancelled a file picker.
    pub(super) fn make_source(
        &mut self,
        kind: &crate::add_source::Kind,
    ) -> Option<(String, SourceConfig)> {
        use crate::add_source::Kind;
        let (cw, ch) = self.canvas_size();
        Some(match kind {
            Kind::Display => (
                "Display Capture".into(),
                SourceConfig::DisplayCapture {
                    monitor_index: 0,
                    display_id: None,
                    capture_cursor: true,
                    max_fps: 0,
                },
            ),
            Kind::DisplayDxgi => (
                "Display Capture (DXGI)".into(),
                SourceConfig::DxgiDisplayCapture {
                    monitor_index: 0,
                    display_id: None,
                    capture_cursor: true,
                    max_fps: 0,
                },
            ),
            Kind::Game => (
                "Game Capture".into(),
                SourceConfig::GameCapture {
                    program: String::new(),
                    capture_cursor: true,
                    capture_audio: false,
                    max_fps: 0,
                },
            ),
            Kind::Window => {
                self.windows = ferrous_capture::list_windows();
                let title = self
                    .windows
                    .first()
                    .map(|w| w.title.clone())
                    .unwrap_or_default();
                (
                    "Window Capture".into(),
                    SourceConfig::WindowCapture {
                        title_contains: title,
                        window_id: None,
                        capture_cursor: true,
                        max_fps: 0,
                    },
                )
            }
            Kind::Image => {
                let path = rfd::FileDialog::new()
                    .add_filter("Images", &["png", "jpg", "jpeg", "bmp", "gif", "webp"])
                    .pick_file()?;
                (
                    path.file_stem()
                        .map(|s| s.to_string_lossy().into_owned())
                        .unwrap_or("Image".into()),
                    SourceConfig::Image { path },
                )
            }
            Kind::Camera => {
                self.refresh_devices();
                let device = self.video_devices.first().cloned().unwrap_or_default();
                (
                    "Video Capture Device".into(),
                    SourceConfig::VideoDevice {
                        device,
                        device_path: None,
                        resolution: None,
                        fps: None,
                        audio_device: None,
                    },
                )
            }
            Kind::Media => {
                let path = rfd::FileDialog::new()
                    .add_filter(
                        "Media",
                        &[
                            "mp4", "mkv", "mov", "webm", "avi", "flv", "ts", "mp3", "wav", "ogg",
                            "flac", "gif",
                        ],
                    )
                    .pick_file()?;
                (
                    path.file_stem()
                        .map(|s| s.to_string_lossy().into_owned())
                        .unwrap_or("Media".into()),
                    SourceConfig::Media {
                        input: path.display().to_string(),
                        looping: true,
                        hw_decode: true,
                    },
                )
            }
            Kind::AppAudio => {
                self.audio_apps = ferrous_capture::list_audio_apps();
                let process = self.audio_apps.first().cloned().unwrap_or_default();
                (
                    "Application Audio".into(),
                    SourceConfig::ApplicationAudio { process },
                )
            }
            Kind::Text => (
                "Text".into(),
                SourceConfig::Text {
                    text: "Hello!".into(),
                    from_file: None,
                    font: String::new(),
                    size: 72.0,
                    bgra: [255, 255, 255, 255],
                    outline: ([0, 0, 0, 255], 0),
                    background: [0, 0, 0, 0],
                    align: TextAlign::Left,
                    wrap_width: 0,
                },
            ),
            Kind::Browser => (
                "Browser".into(),
                SourceConfig::Browser {
                    url: "https://example.com".into(),
                    width: 800,
                    height: 600,
                    fps: 30,
                    css: String::new(),
                    // New sources follow the size they are shown at (up to the page's own size),
                    // so a page shown small doesn't decode the whole page every frame.
                    auto_size: true,
                },
            ),
            Kind::Scene => {
                let own = self.edit_scene().name.clone();
                let other = self
                    .scenes
                    .scenes
                    .iter()
                    .map(|s| s.name.clone())
                    .find(|n| *n != own)?;
                (other.clone(), SourceConfig::Scene { name: other })
            }
            Kind::Link => {
                let first = ferrous_link::discovered()
                    .first()
                    .map(|a| a.name.clone())
                    .unwrap_or_default();
                (
                    "Ferrous Link".into(),
                    SourceConfig::LinkReceiver {
                        sender: first,
                        pin: String::new(),
                    },
                )
            }
            Kind::Color => (
                "Color".into(),
                SourceConfig::Color {
                    bgra: [0x3d, 0x7a, 0xff, 255],
                    width: 400,
                    height: 300,
                },
            ),
            Kind::Pattern => (
                "Test Pattern".into(),
                SourceConfig::TestPattern {
                    width: cw as u32,
                    height: ch as u32,
                },
            ),
            Kind::Plugin(id, name) => (
                name.clone(),
                SourceConfig::Plugin {
                    plugin: id.clone(),
                    settings: String::new(),
                },
            ),
            Kind::Obs(id, name) => (
                name.clone(),
                SourceConfig::ObsPlugin {
                    type_id: id.clone(),
                    name: name.clone(),
                    settings: String::new(),
                },
            ),
        })
    }

    /// The state the source menu shows for `it`.
    pub(super) fn menu_state(&self, it: &ferrous_core::SceneItem, visible: bool) -> MenuState {
        let items = &self.edit_scene().items;
        let len = items.len();
        let at = items.iter().position(|i| i.id == it.id);
        // Items run back-to-front, so raising means moving towards the end.
        let (can_raise, can_lower) = at.map_or((false, false), |i| (i + 1 < len, i > 0));
        MenuState {
            visible,
            locked: it.locked,
            keep_running: it.keep_running,
            color: it.color,
            filter: it.transform.scale_filter,
            blend: it.transform.blend,
            show: it.show_transition,
            hide: it.hide_transition,
            can_paste: self.clip_item.is_some(),
            can_paste_filters: self.clip_filters.is_some(),
            has_size: self
                .engine
                .source_info(it.id)
                .is_some_and(|((w, h), _)| w > 0 && h > 0),
            can_raise,
            can_lower,
        }
    }

    /// +1 = toward the top of the list (drawn later / on top).
    /// Carries out a choice from a source's right-click menu.
    /// `vert`: chosen on the vertical canvas, where visibility and the
    /// transform commands apply to that canvas's own layout.
    pub(super) fn source_action(&mut self, id: u64, action: SourceAction, vert: bool) {
        self.selected = Some(id);
        let (cw, ch) = if vert {
            self.vertical_size().unwrap_or_else(|| self.canvas_size())
        } else {
            self.canvas_size()
        };
        let size = self.engine.source_info(id).map(|(s, _)| s);
        match action {
            SourceAction::Properties => self.props_win = Some(id),
            SourceAction::Filters => self.filters_win = Some(id),
            SourceAction::Rename => {
                let name = self
                    .item_mut(id)
                    .map(|i| i.name.clone())
                    .unwrap_or_default();
                self.rename = Some(Rename::Item(id, name));
            }
            SourceAction::Duplicate => {
                let scene = self.edit_index();
                if let Some(new) = self.scenes.duplicate_item(scene, id) {
                    self.selected = Some(new);
                    self.toast(
                        "Duplicated as a clone of the same source (no second capture).".to_string(),
                        false,
                    );
                }
            }
            SourceAction::Remove => {
                let name = self
                    .item_mut(id)
                    .map(|i| i.name.clone())
                    .unwrap_or_default();
                self.edit_scene_mut().items.retain(|i| i.id != id);
                self.selected = None;
                self.toast_undo(format!("Removed “{name}”"));
                if self.props_win == Some(id) {
                    self.props_win = None;
                }
                if self.filters_win == Some(id) {
                    self.filters_win = None;
                }
            }
            SourceAction::MoveUp => self.move_selected(1),
            SourceAction::MoveDown => self.move_selected(-1),
            SourceAction::MoveTop | SourceAction::MoveBottom => {
                let items = &mut self.edit_scene_mut().items;
                if let Some(i) = items.iter().position(|it| it.id == id) {
                    let it = items.remove(i);
                    // Items are drawn bottom-up: the top of the list is the end.
                    if action == SourceAction::MoveTop {
                        items.push(it)
                    } else {
                        items.insert(0, it)
                    }
                }
            }
            SourceAction::ToggleVisible if vert => {
                if let Some((w, h)) = self.vertical_size() {
                    let (mw, mh) = self.canvas_size();
                    if let Some(p) = self.edit_scene_mut().vertical_placement_mut(
                        id,
                        (w as u32, h as u32),
                        (mw as u32, mh as u32),
                    ) {
                        p.visible = !p.visible;
                    }
                }
            }
            SourceAction::ToggleVisible => {
                if let Some(i) = self.item_mut(id) {
                    i.visible = !i.visible;
                }
            }
            SourceAction::ToggleLock => {
                if let Some(i) = self.item_mut(id) {
                    i.locked = !i.locked;
                }
            }
            SourceAction::AddSource(i) => {
                if let Some(kind) = crate::add_source::Kind::BUILTIN.get(i).cloned() {
                    self.add_source_kind(kind);
                }
            }
            SourceAction::Projector => self.source_projector = Some(id),
            SourceAction::Screenshot => self.pending_shot = Some((id, std::time::Instant::now())),
            SourceAction::SetColor(c) => {
                if let Some(i) = self.item_mut(id) {
                    i.color = c;
                }
            }
            SourceAction::ScaleFilter(f) => {
                if let Some(i) = self.item_mut(id) {
                    i.transform.scale_filter = f;
                }
            }
            SourceAction::Blend(b) => {
                if let Some(i) = self.item_mut(id) {
                    i.transform.blend = b;
                }
            }
            SourceAction::ShowTransition(t) => {
                if let Some(i) = self.item_mut(id) {
                    i.show_transition = t;
                }
            }
            SourceAction::HideTransition(t) => {
                if let Some(i) = self.item_mut(id) {
                    i.hide_transition = t;
                }
            }
            SourceAction::ResizeOutput => {
                if let Some((w, h)) = size.filter(|(w, h)| *w > 0 && *h > 0) {
                    // The encoders need even sides.
                    self.confirm_resize = Some((w & !1, h & !1));
                }
            }
            SourceAction::Copy => {
                self.clip_item = self.item_mut(id).map(|i| i.clone());
                self.toast("Copied. Paste (Reference) shares the same source; Paste (Duplicate) makes its own.".to_string(), false);
            }
            SourceAction::PasteReference | SourceAction::PasteDuplicate => {
                if let Some(copied) = self.clip_item.clone() {
                    let scene = self.edit_index();
                    let new = self.scenes.paste_item(
                        scene,
                        &copied,
                        action == SourceAction::PasteReference,
                    );
                    self.selected = Some(new);
                }
            }
            SourceAction::CopyFilters => {
                self.clip_filters = self
                    .item_mut(id)
                    .map(|i| (i.video_filters.clone(), i.audio_filters.clone()));
                self.toast("Filters copied.".to_string(), false);
            }
            SourceAction::PasteFilters => {
                if let Some((v, a)) = self.clip_filters.clone() {
                    if let Some(i) = self.item_mut(id) {
                        i.video_filters = v;
                        i.audio_filters = a;
                    }
                }
            }
            SourceAction::ToggleKeepRunning => {
                if let Some(i) = self.item_mut(id) {
                    i.keep_running = !i.keep_running;
                }
            }
            SourceAction::RotateCw | SourceAction::RotateCcw => {
                let step = if action == SourceAction::RotateCw {
                    90.0
                } else {
                    -90.0
                };
                self.set_layout(vert, id, size.unwrap_or((0, 0)), |t| {
                    t.rotation = (t.rotation + step).rem_euclid(360.0)
                });
            }
            SourceAction::ResetCrop => {
                self.set_layout(vert, id, size.unwrap_or((0, 0)), |t| t.crop = [0; 4])
            }
            SourceAction::ResetTransform => {
                self.set_layout(vert, id, size.unwrap_or((0, 0)), |t| {
                    *t = Transform::default()
                })
            }
            SourceAction::FitToScreen
            | SourceAction::StretchToScreen
            | SourceAction::CenterOnScreen
            | SourceAction::CenterHorizontally
            | SourceAction::CenterVertically => {
                let Some((w, h)) = size.filter(|(w, _)| *w > 0) else {
                    return;
                };
                self.set_layout(vert, id, (w, h), |t| match action {
                    SourceAction::FitToScreen => *t = fit_rotated(t, w, h, cw, ch),
                    SourceAction::StretchToScreen => {
                        t.x = 0.0;
                        t.y = 0.0;
                        t.scale_x = cw / w.saturating_sub(t.crop[0] + t.crop[2]).max(1) as f32;
                        t.scale_y = ch / h.saturating_sub(t.crop[1] + t.crop[3]).max(1) as f32;
                    }
                    _ => {
                        let (ow, oh) = t.output_size(w, h);
                        if action != SourceAction::CenterVertically {
                            t.x = (cw - ow) / 2.0;
                        }
                        if action != SourceAction::CenterHorizontally {
                            t.y = (ch - oh) / 2.0;
                        }
                    }
                });
            }
        }
    }

    /// True when the scene `name` draws no picture: it's empty, or holds only audio sources and scenes that
    /// themselves show nothing.
    pub(super) fn scene_shows_nothing(&self, name: &str, depth: u8) -> bool {
        use ferrous_core::SourceConfig;
        let Some(scene) = self.scenes.scenes.iter().find(|s| s.name == name) else {
            return false;
        };
        depth < 4
            && scene.items.iter().all(|i| match &i.source {
                SourceConfig::ApplicationAudio { .. } => true,
                SourceConfig::Scene { name } => self.scene_shows_nothing(name, depth + 1),
                _ => false,
            })
    }

    /// The Properties and Filters windows opened from the right-click menu.
    pub(super) fn source_windows(&mut self, ctx: &egui::Context) {
        for (filters, slot) in [(false, self.props_win), (true, self.filters_win)] {
            let Some(id) = slot else { continue };
            let Some(name) = self.item_mut(id).map(|i| i.name.clone()) else {
                if filters {
                    self.filters_win = None
                } else {
                    self.props_win = None
                }
                continue;
            };
            let title = if filters {
                format!("Filters for '{name}'")
            } else {
                format!("Properties for '{name}'")
            };
            let mut open = true;
            let mut done = false;
            egui::Window::new(title)
                .id(egui::Id::new(("source_window", filters)))
                .open(&mut open)
                .collapsible(false)
                .resizable(false)
                .default_width(440.0)
                .show(ctx, |ui| {
                    // Sized to its contents; scrolls only when very tall.
                    let max_h = ctx.content_rect().height() * 0.75;
                    egui::ScrollArea::vertical()
                        .max_height(max_h)
                        .auto_shrink([false, true])
                        .show(ui, |ui| {
                            ui.set_width(440.0);
                            self.properties_contents(
                                ui,
                                id,
                                if filters {
                                    PropsPart::Filters
                                } else {
                                    PropsPart::Settings
                                },
                            );
                        });
                    ui.add_space(6.0);
                    ui.with_layout(Layout::right_to_left(Align::Min), |ui| {
                        done = ui.button("Close").clicked();
                    });
                });
            if !open || done {
                if filters {
                    self.filters_win = None
                } else {
                    self.props_win = None
                }
            }
        }
    }

    fn move_selected(&mut self, dir: i32) {
        let Some(id) = self.selected else { return };
        let items = &mut self.edit_scene_mut().items;
        if let Some(i) = items.iter().position(|it| it.id == id) {
            let j = i as i32 + dir;
            if j >= 0 && (j as usize) < items.len() {
                items.swap(i, j as usize);
            }
        }
    }

    /// Adds a new source of `kind` to the scene being edited, as the Add
    /// Source window would. Returns its id (`None` if a file picker was cancelled).
    pub(super) fn add_source_kind(&mut self, kind: crate::add_source::Kind) -> Option<u64> {
        let (name, cfg) = self.make_source(&kind)?;
        let r = &mut self.settings.ui.recent_sources;
        r.retain(|k| *k != kind.key());
        r.insert(0, kind.key());
        r.truncate(8);
        let id = self.add_configured_source(name, cfg);
        Some(id)
    }

    /// Adds a ready-made source to the scene being edited: the tail of [`add_source_kind`], shared
    /// with "Paste image as source" and the other callers that already have a `SourceConfig`.
    fn add_configured_source(&mut self, name: String, cfg: SourceConfig) -> u64 {
        let target = self.edit_index();
        let id = self.scenes.add_item_to(target, name, cfg);
        self.pending_fit.insert(id);
        self.selected = Some(id);
        id
    }

    /// A picture on the clipboard becomes an Image source. The clipboard module writes the PNG
    /// into the config folder first, so the source survives a restart like any picked file.
    pub(super) fn paste_image_as_source(&mut self) {
        match crate::clipboard_image::paste_image_as_source() {
            Ok(path) => {
                let key = crate::add_source::Kind::Image.key();
                let r = &mut self.settings.ui.recent_sources;
                r.retain(|k| *k != key);
                r.insert(0, key);
                r.truncate(8);
                self.add_configured_source(
                    crate::clipboard_image::source_name().to_string(),
                    SourceConfig::Image { path },
                );
                self.toast("Pasted image added as a source", false);
            }
            Err(e) => self.toast(e, true),
        }
    }

    /// The Sources list of an empty scene: big tiles for the common things.
    fn empty_sources(&mut self, ui: &mut egui::Ui) {
        use crate::add_source::Kind;
        /// The tile's emoji: a glyph size, not a step on the text ramp.
        const TILE_GLYPH: f32 = 20.0;
        ui.label(
            RichText::new("What do you want to show?")
                .font(theme::font_display(theme::TYPE_TITLE))
                .color(theme::text()),
        );
        let tiles: [(&str, &str, Kind, &str); 6] = [
            (
                "🖥",
                "My screen",
                Kind::Display,
                "Everything on your monitor.",
            ),
            ("🪟", "A window", Kind::Window, "One program's window."),
            (
                "🎮",
                "A game",
                Kind::Game,
                "A game that's running (best quality for games).",
            ),
            ("📷", "Camera", Kind::Camera, "A webcam or capture card."),
            ("🔤", "Text", Kind::Text, "A caption or title."),
            ("🖼", "Picture", Kind::Image, "A logo or any image file."),
        ];
        let w = (ui.available_width() - ui.spacing().item_spacing.x) / 2.0;
        let mut pick = None;
        for row in tiles.chunks(2) {
            ui.horizontal(|ui| {
                for (icon, label, kind, tip) in row {
                    // Painted by hand so the icon and the label are each centred.
                    let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, 56.0), Sense::click());
                    let resp = resp.on_hover_text(*tip);
                    resp.widget_info(|| {
                        egui::WidgetInfo::labeled(egui::Role::Button, true, *label)
                    });
                    // The one hover/pressed pair; the accent is not a hover colour, so
                    // the old accent outline is gone (one separator: the fill).
                    let fill = if resp.is_pointer_button_down_on() {
                        theme::pressed_fill()
                    } else if resp.hovered() {
                        theme::hover_fill()
                    } else {
                        theme::control_fill()
                    };
                    let radius = theme::radius_control();
                    let p = ui.painter();
                    p.rect_filled(rect, radius, fill);
                    if resp.has_focus() {
                        p.rect_stroke(rect, radius, theme::focus_ring(), StrokeKind::Inside);
                    }
                    p.text(
                        rect.center() - Vec2::new(0.0, 10.0),
                        Align2::CENTER_CENTER,
                        icon,
                        egui::FontId::proportional(TILE_GLYPH),
                        theme::text(),
                    );
                    p.text(
                        rect.center() + Vec2::new(0.0, 16.0),
                        Align2::CENTER_CENTER,
                        label,
                        theme::font_ui(theme::TYPE_TITLE),
                        theme::text(),
                    );
                    if resp.clicked() {
                        pick = Some(kind.clone());
                    }
                }
            });
        }
        if ui.small_button("More kinds…").clicked() {
            self.open_add_source();
        }
        if let Some(k) = pick {
            self.add_source_kind(k);
        }
        ui.add_space(4.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row() -> egui::Rect {
        egui::Rect::from_min_size(
            egui::Pos2::new(40.0, 100.0),
            Vec2::new(260.0, theme::control_height()),
        )
    }

    /// A failed source says "error" in its accessible name, not just in the warn tint; a healthy
    /// row says nothing extra, and a hidden row keeps the `(hidden)` string it had before.
    #[test]
    fn a_failed_source_row_carries_the_error_marker_and_the_word() {
        assert_eq!(source_row_name("Gaming PC", false, false), "Gaming PC");
        assert_eq!(
            source_row_name("Gaming PC", false, true),
            "Gaming PC (error)"
        );
        assert_eq!(
            source_row_name("Gaming PC", true, false),
            "Gaming PC (hidden)"
        );
        assert_eq!(
            source_row_name("Gaming PC", true, true),
            "Gaming PC (hidden, error)"
        );
        assert_eq!(SOURCE_ERROR_MARKER, "!");
        assert_eq!(SOURCE_ERROR_WORD, "error");
        assert!(source_row_name("Cam", false, true).contains(SOURCE_ERROR_WORD));
        assert!(!source_row_name("Cam", false, false).contains(SOURCE_ERROR_WORD));

        // The row's grid gives a failed source the marker gutter; a healthy row has none.
        let (slot, row) = (theme::control_height_compact(), row());
        assert!(source_row_layout(row, slot, true).marker.is_some());
        assert!(source_row_layout(row, slot, false).marker.is_none());
    }

    /// The fixed column contract: the eye and lock slots are the same two 24 pt cells whether the
    /// error marker is drawn or not. Only the name's left edge moves, by the marker's gutter and
    /// gap, and the name always ends before the eye.
    #[test]
    fn the_error_marker_cannot_move_the_eye_or_lock_slots() {
        let (slot, row) = (theme::control_height_compact(), row());
        let healthy = source_row_layout(row, slot, false);
        let errored = source_row_layout(row, slot, true);

        assert_eq!(
            healthy.eye, errored.eye,
            "the eye does not move for a marker"
        );
        assert_eq!(
            healthy.lock, errored.lock,
            "the lock does not move for a marker"
        );

        // Two slots, right-aligned inside the 8 pt text inset with the row's 8 pt item gap:
        // lock at the edge, the eye one gap before it, and the name one gap before that.
        let gap = theme::SPACE_S;
        assert_eq!(healthy.eye.width(), slot);
        assert_eq!(healthy.lock.width(), slot);
        assert_eq!(errored.lock.right(), row.right() - theme::SPACE_S);
        assert_eq!(errored.eye.right(), errored.lock.left() - gap);
        assert_eq!(
            errored.eye.left(),
            row.right() - theme::SPACE_S - 2.0 * slot - gap
        );

        // The marker sits in the 20 pt gutter at the text inset; the name starts after it.
        let marker = errored.marker.expect("a failed row has a marker");
        assert_eq!(marker.left(), row.left() + theme::SPACE_S);
        assert_eq!(marker.width(), theme::icon_column());
        assert_eq!(healthy.name.left(), row.left() + theme::SPACE_S);
        assert_eq!(errored.name.left(), marker.right() + gap);
        assert_eq!(errored.name.right(), errored.eye.left() - gap);
        assert!(errored.name.width() > 0.0);
    }
}
