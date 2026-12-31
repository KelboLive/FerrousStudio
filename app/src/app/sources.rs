//! Sources dock, source actions, the source menu and source creation.
//!
//! Split out of `app` (see `docs/archive/APP-SPLIT-PLAN.md`); the bodies are unchanged.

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
    CropView,
    FlipH,
    FlipV,
    EditTransform,
    Group,
    Ungroup,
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
    /// A group: it has members instead of a picture.
    group: bool,
    /// How many sources the menu is for.
    many: usize,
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

/// A menu entry's words with their icon in front.
pub(super) fn menu_text(icon: Icon, text: &str) -> egui::Atoms<'static> {
    icons::entry(icon, text)
}

/// A menu row that takes something away: red words as well.
pub(super) fn menu_danger(text: &str) -> egui::Atoms<'static> {
    icons::entry(Icon::Trash, RichText::new(text).color(theme::live()))
}

/// The rows that change what is in front of what.
const FRONT: (Icon, &str) = (Icon::Upload, "Bring to Front");
const UP: (Icon, &str) = (Icon::ArrowUp, "Move Up");
const DOWN: (Icon, &str) = (Icon::ArrowDown, "Move Down");
const BACK: (Icon, &str) = (Icon::Download, "Send to Back");

/// The Transform submenu: the source's right-click menu and the bar under the picture share it.
pub(super) fn transform_menu(ui: &mut egui::Ui) -> Option<SourceAction> {
    use SourceAction as A;
    let mut pick = None;
    let mut group = |ui: &mut egui::Ui, items: &[(Icon, &str, &str, SourceAction)]| {
        for (icon, label, keys, a) in items {
            let button = egui::Button::new(menu_text(*icon, label)).shortcut_text(*keys);
            if ui.add(button).clicked() {
                pick = Some(*a);
                ui.close();
            }
        }
    };
    ui.set_min_width(250.0);
    group(
        ui,
        &[(
            Icon::Sliders,
            "Edit Transform\u{2026}",
            "Ctrl+E",
            A::EditTransform,
        )],
    );
    ui.separator();
    group(
        ui,
        &[
            (Icon::Fit, "Fit to Screen", "Ctrl+F", A::FitToScreen),
            (
                Icon::Transform,
                "Stretch to Screen",
                "Ctrl+S",
                A::StretchToScreen,
            ),
            (
                Icon::Center,
                "Center on Screen",
                "Ctrl+D",
                A::CenterOnScreen,
            ),
            (
                Icon::Center,
                "Center Horizontally",
                "",
                A::CenterHorizontally,
            ),
            (Icon::Center, "Center Vertically", "", A::CenterVertically),
        ],
    );
    ui.separator();
    group(
        ui,
        &[
            (Icon::Redo, "Rotate 90° Clockwise", "", A::RotateCw),
            (Icon::Undo, "Rotate 90° Counter-clockwise", "", A::RotateCcw),
            (Icon::FlipH, "Flip Horizontally", "", A::FlipH),
            (Icon::FlipV, "Flip Vertically", "", A::FlipV),
        ],
    );
    ui.separator();
    group(
        ui,
        &[
            (Icon::Crop, "Crop", "Alt+Drag", A::CropView),
            (Icon::Crop, "Remove Crop", "", A::ResetCrop),
            (Icon::Close, "Reset Transform", "Ctrl+R", A::ResetTransform),
        ],
    );
    pick
}

/// A source's right-click menu (Sources list and canvas).
///
/// The everyday actions come first and the rest is grouped into submenus, so the whole menu fits on
/// a small screen. Remove is last, on its own.
pub(super) fn source_menu(ui: &mut egui::Ui, m: MenuState) -> Option<SourceAction> {
    use ferrous_core::{BlendMode, ItemTransition, ItemTransitionKind, ScaleFilter};
    let pick: std::cell::Cell<Option<SourceAction>> = std::cell::Cell::new(None);
    ui.set_min_width(230.0);
    let item = |ui: &mut egui::Ui, label: egui::Atoms<'static>, a: SourceAction| {
        if ui.button(label).clicked() {
            pick.set(Some(a));
            ui.close();
        }
    };
    let maybe =
        |ui: &mut egui::Ui, on: bool, label: egui::Atoms<'static>, keys: &str, a: SourceAction| {
            if ui
                .add_enabled(on, egui::Button::new(label).shortcut_text(keys))
                .clicked()
            {
                pick.set(Some(a));
                ui.close();
            }
        };
    if m.group || m.many > 1 {
        // What works on a group or on several at once; the rest is for one source's picture.
        if m.many > 1 {
            ui.label(RichText::new(format!("{} sources", m.many)).color(theme::muted()));
            let label = menu_text(Icon::Group, "Group");
            maybe(ui, true, label, "Ctrl+G", SourceAction::Group);
        } else {
            let label = menu_text(Icon::Rename, "Rename\u{2026}");
            maybe(ui, true, label, "F2", SourceAction::Rename);
            let label = menu_text(Icon::Layers, "Ungroup");
            maybe(ui, true, label, "Ctrl+Shift+G", SourceAction::Ungroup);
        }
        ui.separator();
        let (icon, label) = if m.visible {
            (Icon::EyeOff, "Hide")
        } else {
            (Icon::Eye, "Show")
        };
        item(ui, menu_text(icon, label), SourceAction::ToggleVisible);
        let (icon, label) = if m.locked {
            (Icon::Unlock, "Unlock")
        } else {
            (Icon::Lock, "Lock")
        };
        item(ui, menu_text(icon, label), SourceAction::ToggleLock);
        ui.separator();
        ui.menu_button(menu_text(Icon::Transform, "Transform"), |ui| {
            ui.set_min_width(230.0);
            for (show, icon, label, keys, a) in [
                (
                    true,
                    Icon::Sliders,
                    "Edit Transform\u{2026}",
                    "Ctrl+E",
                    SourceAction::EditTransform,
                ),
                (
                    m.many == 1,
                    Icon::Fit,
                    "Fit to Screen",
                    "Ctrl+F",
                    SourceAction::FitToScreen,
                ),
                (
                    true,
                    Icon::Center,
                    "Center on Screen",
                    "Ctrl+D",
                    SourceAction::CenterOnScreen,
                ),
                (
                    true,
                    Icon::Center,
                    "Center Horizontally",
                    "",
                    SourceAction::CenterHorizontally,
                ),
                (
                    true,
                    Icon::Center,
                    "Center Vertically",
                    "",
                    SourceAction::CenterVertically,
                ),
            ] {
                if show {
                    maybe(ui, true, menu_text(icon, label), keys, a);
                }
            }
        });
        ui.menu_button(menu_text(Icon::Layers, "Order"), |ui| {
            for (on, label, a) in [
                (m.can_raise, FRONT, SourceAction::MoveTop),
                (m.can_raise, UP, SourceAction::MoveUp),
                (m.can_lower, DOWN, SourceAction::MoveDown),
                (m.can_lower, BACK, SourceAction::MoveBottom),
            ] {
                maybe(ui, on, menu_text(label.0, label.1), "", a);
            }
        });
        ui.separator();
        let label = menu_danger("Remove");
        maybe(ui, true, label, "Del", SourceAction::Remove);
        return pick.get();
    }
    maybe(
        ui,
        true,
        menu_text(Icon::Rename, "Rename\u{2026}"),
        "F2",
        SourceAction::Rename,
    );
    maybe(
        ui,
        true,
        menu_text(Icon::Group, "Put in a Group"),
        "Ctrl+G",
        SourceAction::Group,
    );
    item(
        ui,
        menu_text(Icon::Filters, "Filters"),
        SourceAction::Filters,
    );
    item(
        ui,
        menu_text(Icon::Sliders, "Properties"),
        SourceAction::Properties,
    );
    ui.separator();
    item(
        ui,
        if m.visible {
            menu_text(Icon::EyeOff, "Hide")
        } else {
            menu_text(Icon::Eye, "Show")
        },
        SourceAction::ToggleVisible,
    );
    item(
        ui,
        if m.locked {
            menu_text(Icon::Unlock, "Unlock")
        } else {
            menu_text(Icon::Lock, "Lock")
        },
        SourceAction::ToggleLock,
    );
    ui.separator();
    ui.menu_button(menu_text(Icon::Transform, "Transform"), |ui| {
        if let Some(a) = transform_menu(ui) {
            pick.set(Some(a));
            ui.close();
        }
    });
    ui.menu_button(menu_text(Icon::Layers, "Order"), |ui| {
        maybe(
            ui,
            m.can_raise,
            menu_text(FRONT.0, FRONT.1),
            "",
            SourceAction::MoveTop,
        );
        maybe(
            ui,
            m.can_raise,
            menu_text(UP.0, UP.1),
            "",
            SourceAction::MoveUp,
        );
        maybe(
            ui,
            m.can_lower,
            menu_text(DOWN.0, DOWN.1),
            "",
            SourceAction::MoveDown,
        );
        maybe(
            ui,
            m.can_lower,
            menu_text(BACK.0, BACK.1),
            "",
            SourceAction::MoveBottom,
        );
    });
    ui.menu_button(menu_text(Icon::Color, "Appearance"), |ui| {
        crate::kit::form_menu(ui, menu_text(Icon::Color, "Set Color"), |ui| {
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
            ui.add_space(theme::SPACE_XS);
            // In place: a colour button would open a popup of its own, and that closes the menu.
            let [r, g, b] = m.color.unwrap_or([255, 255, 255]);
            let mut custom = Color32::from_rgb(r, g, b);
            ui.spacing_mut().slider_width = 216.0;
            let opaque = egui::color_picker::Alpha::Opaque;
            if egui::color_picker::color_picker_color32(ui, &mut custom, opaque) {
                let c = [custom.r(), custom.g(), custom.b()];
                pick.set(Some(SourceAction::SetColor(Some(c))));
            }
            if ui
                .add_enabled(m.color.is_some(), egui::Button::new("Reset"))
                .clicked()
            {
                pick.set(Some(SourceAction::SetColor(None)));
                ui.close();
            }
        });
        ui.menu_button(menu_text(Icon::Fit, "Scale Filtering"), |ui| {
            for f in ScaleFilter::ALL {
                if ui.radio(m.filter == f, f.label()).clicked() {
                    pick.set(Some(SourceAction::ScaleFilter(f)));
                    ui.close();
                }
            }
        });
        ui.menu_button(menu_text(Icon::Layers, "Blending Mode"), |ui| {
            for b in BlendMode::ALL {
                if ui.radio(m.blend == b, b.label()).clicked() {
                    pick.set(Some(SourceAction::Blend(b)));
                    ui.close();
                }
            }
        });
    });
    let transition_menu =
        |ui: &mut egui::Ui,
         (icon, title): (Icon, &str),
         cur: Option<ItemTransition>,
         make: fn(Option<ItemTransition>) -> SourceAction| {
            ui.menu_button(menu_text(icon, title), |ui| {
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
    ui.menu_button(menu_text(Icon::Swap, "Show and Hide Transitions"), |ui| {
        transition_menu(
            ui,
            (Icon::Eye, "When Shown"),
            m.show,
            SourceAction::ShowTransition,
        );
        transition_menu(
            ui,
            (Icon::EyeOff, "When Hidden"),
            m.hide,
            SourceAction::HideTransition,
        );
    });
    ui.separator();
    ui.menu_button(menu_text(Icon::Copy, "Copy and Paste"), |ui| {
        maybe(
            ui,
            true,
            menu_text(Icon::Copy, "Copy"),
            "Ctrl+C",
            SourceAction::Copy,
        );
        maybe(
            ui,
            m.can_paste,
            menu_text(Icon::Import, "Paste (Reference)"),
            "Ctrl+V",
            SourceAction::PasteReference,
        );
        maybe(
            ui,
            m.can_paste,
            menu_text(Icon::Import, "Paste (Duplicate)"),
            "",
            SourceAction::PasteDuplicate,
        );
        ui.separator();
        item(
            ui,
            menu_text(Icon::Filters, "Copy Filters"),
            SourceAction::CopyFilters,
        );
        maybe(
            ui,
            m.can_paste_filters,
            menu_text(Icon::Filters, "Paste Filters"),
            "",
            SourceAction::PasteFilters,
        );
    });
    item(
        ui,
        menu_text(Icon::Copy, "Duplicate (as a clone)"),
        SourceAction::Duplicate,
    );
    ui.menu_button(menu_text(Icon::Dots, "More"), |ui| {
        ui.menu_button(menu_text(Icon::Plus, "Add Source"), |ui| {
            for (i, k) in crate::add_source::Kind::BUILTIN.iter().enumerate() {
                let (icon, hue) = k.look();
                item(
                    ui,
                    icons::entry_in(icon, hue, k.title()),
                    SourceAction::AddSource(i),
                );
            }
        });
        if ui
            .button(menu_text(Icon::Display, "Open Source Projector"))
            .on_hover_text("Double-click the window for full screen on its monitor.")
            .clicked()
        {
            pick.set(Some(SourceAction::Projector));
            ui.close();
        }
        item(
            ui,
            menu_text(Icon::Image, "Save Source Screenshot"),
            SourceAction::Screenshot,
        );
        item(
            ui,
            menu_text(
                Icon::Lightning,
                if m.keep_running {
                    "Allow to sleep when hidden"
                } else {
                    "Keep running when hidden"
                },
            ),
            SourceAction::ToggleKeepRunning,
        );
        if ui
            .add_enabled(
                m.has_size,
                egui::Button::new(menu_text(Icon::Transform, "Resize output (source size)")),
            )
            .on_hover_text("Sets the canvas to this source's size.")
            .clicked()
        {
            pick.set(Some(SourceAction::ResizeOutput));
            ui.close();
        }
    });
    ui.separator();
    if ui
        .add(egui::Button::new(menu_danger("Remove")).shortcut_text("Del"))
        .clicked()
    {
        pick.set(Some(SourceAction::Remove));
        ui.close();
    }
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
    /// The source's icon.
    tile: egui::Rect,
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
const SOURCE_TILE: f32 = 26.0;
const SOURCE_ROW_H: f32 = 38.0;

/// The icon and colour a kind of source wears everywhere: its row, its scene's picture, the bar
/// under the preview and Add Source.
pub(super) fn source_look(source: &SourceConfig) -> (Icon, Color32) {
    use theme::hue;
    match source {
        SourceConfig::DisplayCapture { .. } | SourceConfig::DxgiDisplayCapture { .. } => {
            (Icon::Display, hue::cyan())
        }
        SourceConfig::WindowCapture { .. } => (Icon::Window, hue::blue()),
        SourceConfig::GameCapture { .. } => (Icon::Game, hue::violet()),
        SourceConfig::Image { .. } => (Icon::Image, hue::green()),
        SourceConfig::Color { .. } => (Icon::Color, hue::pink()),
        SourceConfig::TestPattern { .. } => (Icon::Pattern, hue::grey()),
        SourceConfig::VideoDevice { .. } => (Icon::Webcam, hue::blue()),
        SourceConfig::Text { .. } => (Icon::Text, hue::amber()),
        SourceConfig::Clock { .. } => (Icon::Clock, hue::cyan()),
        SourceConfig::Scene { .. } => (Icon::Scene, theme::accent()),
        SourceConfig::Clone { .. } => (Icon::Copy, hue::grey()),
        SourceConfig::Group => (Icon::Group, hue::grey()),
        SourceConfig::Browser { .. } => (Icon::Browser, hue::teal()),
        SourceConfig::LinkReceiver { .. } => (Icon::Link, hue::teal()),
        SourceConfig::Plugin { .. } | SourceConfig::ObsPlugin { .. } => {
            (Icon::Puzzle, hue::amber())
        }
        SourceConfig::ApplicationAudio { .. } => (Icon::Speaker, hue::amber()),
        SourceConfig::Media { .. } => (Icon::Media, hue::pink()),
    }
}

fn source_row_layout(row: egui::Rect, slot: f32, errored: bool) -> SourceRowLayout {
    let content = row.shrink2(Vec2::new(theme::SPACE_S, 0.0));
    let gap = theme::SPACE_S;
    let top = row.center().y - slot / 2.0;
    // The eye is at the edge, as in OBS; the lock beside it shows only on a locked source.
    let eye = egui::Rect::from_min_size(
        egui::Pos2::new(content.right() - slot, top),
        Vec2::splat(slot),
    );
    let lock =
        egui::Rect::from_min_size(egui::Pos2::new(eye.left() - slot, top), Vec2::splat(slot));
    // Every row starts with the source's tile, so the names line up; a failed source shows its
    // warning in the same place.
    let tile = egui::Rect::from_min_size(
        egui::Pos2::new(content.left(), row.center().y - SOURCE_TILE / 2.0),
        Vec2::splat(SOURCE_TILE),
    );
    let marker = errored.then_some(tile);
    let name_left = tile.right() + gap + 2.0;
    let name = egui::Rect::from_min_max(
        egui::Pos2::new(name_left, content.top()),
        egui::Pos2::new(lock.left() - gap, content.bottom()),
    );
    SourceRowLayout {
        tile,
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
        let size = |(w, h): (f32, f32)| (w as u32, h as u32);
        let picked = super::canvas_edit_switch_ui(
            ui,
            self.settings.output,
            (size(self.canvas_size()), self.vertical_size().map(size)),
            self.editing_vertical(),
        );
        if let Some(vertical) = picked {
            self.edit_vertical = vertical;
            // Switching is navigation, not a scene write: draw the other canvas this frame.
            ui.ctx().request_repaint();
        }
        ui.add_space(theme::SPACE_S);
    }

    pub(super) fn sources_dock(&mut self, ui: &mut egui::Ui) {
        theme::card().show(ui, |ui| {
            ui.set_width(ui.available_width());
            widgets::dock_title(ui, "Sources");
            // Only a profile with two canvases has a canvas to choose.
            if self.vertical_size().is_some() {
                self.canvas_edit_switch(ui);
            }
            ui.set_min_height(ui.available_height());
            let in_header =
                self.header_free && widgets::header_fits(header_bar(ui), 62.0, GRIP_W, 4);
            let reserve = if in_header {
                0.0
            } else {
                widgets::TOOLBAR_HEIGHT
            };
            let list_h = (ui.available_height() - reserve).max(30.0);
            egui::ScrollArea::vertical()
                .id_salt("sources_list")
                .max_height(list_h)
                .min_scrolled_height(list_h)
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    let rows = super::source_rows::rows(self.edit_scene());
                    let ids: Vec<u64> = rows.iter().map(|r| r.id).collect();
                    let tree = rows.iter().any(|r| r.group.is_some());
                    let pitch = SOURCE_ROW_H + ui.spacing().item_spacing.y;
                    let list = Rect::from_min_size(
                        ui.cursor().min,
                        Vec2::new(ui.available_width(), rows.len() as f32 * pitch),
                    );
                    let mut click = None;
                    let mut toggle_group = None;
                    if ids.is_empty() {
                        self.empty_sources(ui);
                    }
                    for (row_idx, id) in ids.iter().copied().enumerate() {
                        // The engine's reason a source failed to start (or was lost). Kept as the
                        // marker's hover so the row explains itself, not just "error".
                        let source_error = self.engine.source_info(id).and_then(|(_, e)| e);
                        let errored = source_error.is_some();
                        let line = rows[row_idx];
                        let selected = self.is_selected(id);
                        let dragged = self.row_drag.as_ref().is_some_and(|d| d.ids.contains(&id));
                        let menu = self
                            .edit_scene()
                            .items
                            .iter()
                            .find(|i| i.id == id)
                            .map(|i| self.menu_state(i, true));
                        let group_shown = line.group.map(|_| self.shown_on(true, id));
                        let mut rename_done = None;
                        let mut toggle_eye = None;
                        let mut open_props = false;
                        let mut menu_action = None;
                        let vertical_on = self.vertical_size().is_some();
                        // The canvas this row's eye, "(hidden)" and menu act on. The other canvas
                        // is only used to tell the eye it is hidden there too.
                        let editing_vertical = self.editing_vertical();
                        let vertical_vis: Vec<(u64, bool)> = self
                            .edit_scene()
                            .vertical
                            .iter()
                            .map(|p| (p.item_id, p.visible))
                            .collect();
                        let cur = self.edit_index();
                        let rename = &mut self.rename;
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
                            .allocate_space(Vec2::new(ui.available_width(), SOURCE_ROW_H))
                            .1;
                        let resp = ui.interact(
                            row,
                            egui::Id::new(("source_row", id)),
                            Sense::click_and_drag(),
                        );
                        // Visibility is per canvas: the eye reads the canvas being edited, and the
                        // other canvas only dims it with a tooltip (one icon, two canvases).
                        let vertical_here = vertical_vis
                            .iter()
                            .find(|(i, _)| *i == id)
                            .map(|(_, v)| *v)
                            .or(group_shown);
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
                            } else {
                                if let Some(c) = tint {
                                    p.rect_filled(row, radius, c.linear_multiply(0.18));
                                }
                                let lit = crate::kit::lit(ui, &resp);
                                p.rect_filled(row, radius, theme::hover_fill().gamma_multiply(lit));
                            }
                            if resp.has_focus() {
                                p.rect_stroke(row, radius, theme::focus_ring(), StrokeKind::Inside);
                            }
                        }
                        if resp.clicked() || resp.secondary_clicked() || resp.drag_started() {
                            click = Some((id, resp.clicked()));
                        }
                        if resp.drag_started() {
                            // Filled in once the click above has settled the selection.
                            let from = ui.input(|i| i.pointer.press_origin());
                            self.row_drag = Some(super::source_rows::RowDrag {
                                ids: Vec::new(),
                                from_x: from.map_or(row.left(), |p| p.x),
                                depth: line.depth,
                            });
                        }
                        if resp.double_clicked() {
                            match line.group {
                                Some(_) => toggle_group = Some(id),
                                None => open_props = true,
                            }
                        }
                        // The rows are painted by hand, so keyboard activation is handled here: Enter
                        // selects and opens Properties, Space toggles visibility on the canvas being
                        // edited, and the arrows move between sources.
                        if resp.has_focus() {
                            if ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                                click = Some((id, true));
                                open_props = true;
                            }
                            if ui.input(|i| i.key_pressed(egui::Key::Space)) {
                                click = Some((id, true));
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
                                click = Some((ids[t], true));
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
                        let inset = if tree { 14.0 } else { 0.0 }
                            + line.depth as f32 * super::source_rows::INDENT;
                        let mut inner = row;
                        inner.min.x += inset;
                        let cols = source_row_layout(inner, slot, errored);
                        if let Some(open) = line.group {
                            let r = Rect::from_center_size(
                                Pos2::new(cols.tile.left() - 9.0, row.center().y),
                                Vec2::new(18.0, slot),
                            );
                            let caret =
                                ui.interact(r, egui::Id::new(("source_open", id)), Sense::click());
                            let colour = if caret.hovered() {
                                theme::text()
                            } else {
                                theme::muted()
                            };
                            let icon = if open {
                                Icon::CaretDown
                            } else {
                                Icon::CaretRight
                            };
                            icons::paint(
                                ui.painter(),
                                Rect::from_center_size(r.center(), Vec2::splat(12.0)),
                                icon,
                                colour,
                            );
                            let tip = if open {
                                "Close the group"
                            } else {
                                "Open the group"
                            };
                            caret.widget_info(|| {
                                egui::WidgetInfo::selected(egui::Role::Button, true, open, tip)
                            });
                            if caret.on_hover_text(tip).clicked() {
                                toggle_group = Some(id);
                            }
                        }
                        let bright = vis_here && line.shown && !dragged;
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
                            let lit = crate::kit::lit(ui, &resp);
                            let p = ui.painter();
                            // On: a tile in its colour, as the kind of source has at the left of the
                            // row. Off: only the outline, so a list of hidden sources stays quiet.
                            let side = rect.width().min(rect.height()).min(24.0);
                            let tile =
                                egui::Rect::from_center_size(rect.center(), Vec2::splat(side));
                            let hue = icons::hue_of(ic);
                            if on {
                                // Quieter when it is on here and hidden on the other canvas.
                                let hue = if dim { hue.gamma_multiply(0.55) } else { hue };
                                p.rect_filled(tile, 7.0, hue.gamma_multiply(0.16 * lit));
                                icons::wash_tile(p, tile, ic, hue);
                            } else {
                                p.rect_filled(tile, 7.0, theme::hover_fill().gamma_multiply(lit));
                                let ink = theme::muted().gamma_multiply(0.75);
                                let ink = ink.lerp_to_gamma(theme::text(), lit);
                                icons::paint(p, tile.shrink(tile.width() * 0.18), ic, ink);
                            }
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
                            if vis_here { Icon::Eye } else { Icon::EyeOff },
                            vis_here,
                            vis_other == Some(false),
                            &eye_tip,
                        ) {
                            toggle_eye = Some(id);
                        }
                        // The non-colour cue for a failed source: a warn `!` in its fixed gutter,
                        // with the engine's reason on hover. The row's accessible name carries
                        // "(error)" too, so neither the marker nor the tint is the only cue.
                        let (kind_icon, kind_colour) = source_look(&item.source);
                        if !errored {
                            icons::tile(
                                ui.painter(),
                                cols.tile,
                                kind_icon,
                                if bright { kind_colour } else { theme::faint() },
                            );
                        }
                        if let Some(rect) = cols.marker {
                            icons::tile(ui.painter(), rect, Icon::Warn, theme::warn());
                            ui.scope_builder(
                                egui::UiBuilder::new()
                                    .max_rect(rect)
                                    .layout(Layout::left_to_right(Align::Center)),
                                |ui| {
                                    let mark = ui.add(
                                        egui::Label::new(
                                            RichText::new(SOURCE_ERROR_MARKER)
                                                .font(theme::font_ui(theme::TYPE_MICRO))
                                                .color(Color32::TRANSPARENT),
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
                                            super::scenes::start_rename(ui.ctx(), &r, buf);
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
                                let mut text = RichText::new(&item.name);
                                if !bright {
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
                        if let Some(menu) = menu {
                            let state = MenuState {
                                visible: vis_here,
                                ..menu
                            };
                            resp.context_menu(|ui| menu_action = source_menu(ui, state));
                        }
                        if let Some(id) = toggle_eye {
                            let on = !self.shown_on(editing_vertical, id);
                            self.show_on(editing_vertical, id, on);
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
                    if let Some((id, pressed)) = click {
                        let held = ui.input(super::selection::click_modifiers);
                        let (add, through) = (held.ctrl || held.command, held.shift);
                        if pressed && through {
                            self.select_through(&ids, id);
                        } else if pressed && add {
                            self.toggle_selected(id);
                        } else if pressed || !self.is_selected(id) {
                            self.select_only(Some(id));
                        }
                    }
                    if let Some(id) = toggle_group {
                        if let Some(i) = self.item_mut(id) {
                            i.collapsed = !i.collapsed;
                        }
                    }
                    let picked = self.selection();
                    if let Some(d) = self.row_drag.as_mut().filter(|d| d.ids.is_empty()) {
                        d.ids = picked;
                    }
                    self.drag_rows(ui, &rows, list, pitch);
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
            let tools = |ui: &mut egui::Ui, tb: &widgets::Toolbar| {
                if tb.icon(ui, Icon::Plus, "Add a source", true).clicked() {
                    self.open_add_source();
                }
                if tb
                    .icon(ui, Icon::Trash, "Remove source", sel.is_some())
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
            };
            if in_header {
                widgets::header_toolbar(ui, header_bar(ui), GRIP_W, 4, tools);
            } else {
                widgets::toolbar(ui, 4, tools);
            }
        });
    }

    /// A new source of `kind` with sensible defaults. `None` if the user
    /// cancelled a file picker.
    pub(super) fn make_source(
        &mut self,
        kind: &crate::add_source::Kind,
    ) -> Option<(String, SourceConfig)> {
        self.new_source(kind, true)
    }

    /// [`Self::make_source`]; without `ask`, a source that needs a file starts without one.
    pub(super) fn new_source(
        &mut self,
        kind: &crate::add_source::Kind,
        ask: bool,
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
            Kind::Image if !ask => (
                "Image".into(),
                SourceConfig::Image {
                    path: std::path::PathBuf::new(),
                },
            ),
            Kind::Media if !ask => (
                "Media".into(),
                SourceConfig::Media {
                    input: String::new(),
                    looping: true,
                    hw_decode: true,
                },
            ),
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
            Kind::Clock => (
                "Clock".into(),
                SourceConfig::Clock {
                    mode: ferrous_core::ClockMode::Clock,
                    duration_secs: 300,
                    use_24h: true,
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
                    gpu_path: false,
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
        // Back to front, so raising means moving towards the end.
        let order = self.scenes.siblings(self.edit_index(), it.parent);
        let at = order.iter().position(|i| *i == it.id);
        let (can_raise, can_lower) = at.map_or((false, false), |i| (i + 1 < order.len(), i > 0));
        let many = if self.is_selected(it.id) {
            self.selection().len()
        } else {
            1
        };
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
            can_raise: can_raise || many > 1,
            can_lower: can_lower || many > 1,
            group: matches!(it.source, SourceConfig::Group),
            many,
        }
    }

    /// +1 = toward the top of the list (drawn later / on top).
    /// Carries out a choice from a source's right-click menu.
    /// `vert`: chosen on the vertical canvas, where visibility and the
    /// transform commands apply to that canvas's own layout.
    pub(super) fn source_action_one(&mut self, id: u64, action: SourceAction, vert: bool) {
        self.selected = Some(id);
        let (cw, ch) = if vert {
            self.vertical_size().unwrap_or_else(|| self.canvas_size())
        } else {
            self.canvas_size()
        };
        let size = self.engine.source_info(id).map(|(s, _)| s);
        if self.is_group(id) {
            // A group has no picture: only what places it, and the list actions, mean anything.
            match action {
                SourceAction::FitToScreen
                | SourceAction::CenterOnScreen
                | SourceAction::CenterHorizontally
                | SourceAction::CenterVertically => {
                    let multi = std::mem::take(&mut self.multi);
                    self.place_as_one(action, vert);
                    self.multi = multi;
                    return;
                }
                SourceAction::Properties
                | SourceAction::Filters
                | SourceAction::Duplicate
                | SourceAction::Copy
                | SourceAction::StretchToScreen
                | SourceAction::ResetTransform
                | SourceAction::RotateCw
                | SourceAction::RotateCcw
                | SourceAction::FlipH
                | SourceAction::FlipV
                | SourceAction::ResetCrop
                | SourceAction::CropView
                | SourceAction::ScaleFilter(_)
                | SourceAction::Blend(_)
                | SourceAction::ShowTransition(_)
                | SourceAction::HideTransition(_) => return,
                _ => {}
            }
        }
        match action {
            // Handled for the whole selection before it gets here.
            SourceAction::Group | SourceAction::Ungroup | SourceAction::EditTransform => {}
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
                self.forget_source(id);
                self.scenes.remove_item(id);
                self.select_only(None);
                self.toast_undo(format!("Removed “{name}”"));
            }
            SourceAction::MoveUp => self.step_items(&[id], 1),
            SourceAction::MoveDown => self.step_items(&[id], -1),
            SourceAction::MoveTop | SourceAction::MoveBottom => {
                let scene = self.edit_index();
                let parent = self.item_mut(id).and_then(|i| i.parent);
                // Items are drawn bottom-up: the top of the list is the end.
                let front = (action == SourceAction::MoveTop)
                    .then(|| self.scenes.siblings(scene, parent).last().copied())
                    .flatten();
                if let Err(e) = self.scenes.place_items(scene, &[id], parent, front) {
                    self.toast(e, true);
                }
            }
            SourceAction::ToggleVisible => {
                let on = !self.shown_on(vert, id);
                self.show_on(vert, id, on);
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
            SourceAction::FlipH => {
                self.set_layout(vert, id, size.unwrap_or((0, 0)), |t| t.flip_x = !t.flip_x)
            }
            SourceAction::FlipV => {
                self.set_layout(vert, id, size.unwrap_or((0, 0)), |t| t.flip_y = !t.flip_y)
            }
            SourceAction::CropView => {
                self.selected = Some(id);
                self.open_crop(vert);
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
                format!("Filters for {name}")
            } else {
                format!("Properties for {name}")
            };
            let mut open = true;
            // A list with its settings beside it, or one column of settings.
            let wide =
                if filters { 780.0_f32 } else { 440.0 }.min(ctx.content_rect().width() - 40.0);
            egui::Window::new(title)
                .id(egui::Id::new(("source_window", filters)))
                .open(&mut open)
                .collapsible(false)
                .resizable(false)
                .default_width(wide)
                .show(ctx, |ui| {
                    // Sized to its contents; scrolls only when very tall.
                    let max_h = ctx.content_rect().height() * 0.75;
                    egui::ScrollArea::vertical()
                        .max_height(max_h)
                        .auto_shrink([false, true])
                        .show(ui, |ui| {
                            ui.set_width(wide);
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
                });
            if !open {
                if filters {
                    self.filters_win = None
                } else {
                    self.props_win = None
                }
            }
        }
    }

    fn move_selected(&mut self, dir: i32) {
        self.step_items(&self.selection(), dir);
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

    /// Adds a ready-made source to the scene being edited: the tail of `add_source_kind`, shared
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
        ui.label(
            RichText::new("What do you want to show?")
                .font(theme::font_display(theme::TYPE_TITLE))
                .color(theme::text()),
        );
        use theme::hue;
        let tiles = [
            (
                Icon::Game,
                hue::violet(),
                "A game",
                "Finds and follows it",
                Kind::Game,
            ),
            (
                Icon::Display,
                hue::cyan(),
                "My screen",
                "Everything on it",
                Kind::Display,
            ),
            (
                Icon::Window,
                hue::blue(),
                "A window",
                "One app",
                Kind::Window,
            ),
            (
                Icon::Webcam,
                hue::blue(),
                "Camera",
                "Or a capture card",
                Kind::Camera,
            ),
            (
                Icon::Text,
                hue::amber(),
                "Text",
                "A title or caption",
                Kind::Text,
            ),
            (
                Icon::Image,
                hue::green(),
                "Picture",
                "A logo or image",
                Kind::Image,
            ),
        ];
        // One under the other in a narrow dock, so the words stay whole.
        let columns = if ui.available_width() >= 300.0 { 2 } else { 1 };
        let gap = ui.spacing().item_spacing.x;
        let w = (ui.available_width() - gap * (columns as f32 - 1.0)) / columns as f32;
        let mut pick = None;
        for row in tiles.chunks(columns) {
            ui.horizontal(|ui| {
                for (icon, hue, title, text, kind) in row {
                    let look = crate::sheet::Tile {
                        icon: *icon,
                        hue: *hue,
                        title,
                        text,
                        badge: None,
                    };
                    if crate::sheet::tile(ui, Vec2::new(w, 54.0), &look, false).clicked() {
                        pick = Some(kind.clone());
                    }
                }
            });
        }
        if crate::kit::secondary(ui, Some(Icon::Plus), "Everything else").clicked() {
            self.open_add_source();
        }
        if let Some(k) = pick {
            self.add_source_kind(k);
        }
        ui.add_space(theme::SPACE_XS);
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

        // Two slots at the right edge, side by side: the lock, then the eye.
        let gap = theme::SPACE_S;
        assert_eq!(healthy.eye.width(), slot);
        assert_eq!(healthy.lock.width(), slot);
        assert_eq!(errored.eye.right(), row.right() - theme::SPACE_S);
        assert_eq!(errored.lock.right(), errored.eye.left());

        // The marker takes the tile's place, so the names line up whatever the state.
        let marker = errored.marker.expect("a failed row has a marker");
        assert_eq!(marker, healthy.tile);
        assert_eq!(healthy.name, errored.name);
        assert!(errored.name.left() > marker.right());
        assert_eq!(errored.name.right(), errored.lock.left() - gap);
        assert!(errored.name.width() > 0.0);
    }
}
