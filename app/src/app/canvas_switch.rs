//! Canvas output mode switching.
//!
//! Manages the output mode switch (horizontal/vertical) in the canvas dock,
//! including mode icons and dock ownership.

// Moved verbatim from app/mod.rs (APP-SPLIT-PLAN-2, commit 3).
use super::*;

/// Which canvas dock carries the output-mode switch while `canvas` is drawing: the Preview whenever
/// it is open, otherwise the canvas itself (a vertical-only layout closes the Preview). One dock owns
/// it in every mode, so there are never two controls for one value; the other shows none.
pub(super) fn canvas_switch_owner(
    canvas: crate::layout::Dock,
    preview_open: bool,
) -> crate::layout::Dock {
    use crate::layout::Dock;
    if canvas == Dock::Preview || !preview_open {
        canvas
    } else {
        Dock::Preview
    }
}

/// The modes with the icons their docks have in the Docks menu.
const MODES: [(Icon, &str); 3] = [
    (Icon::Display, "Landscape"),
    (Icon::Phone, "Vertical"),
    (Icon::Layers, "Both"),
];

fn mode_labels() -> [String; 3] {
    MODES.map(|(icon, name)| format!("{}  {name}", icon.glyph()))
}

/// What a canvas dock's title keeps for itself beside the switch.
const TITLE_ROOM: f32 = 128.0;

/// How wide the switch is as three buttons, and as the drop-down it becomes where they do not fit.
#[derive(Clone, Copy)]
pub struct SwitchWidths {
    pub buttons: f32,
    pub list: f32,
}

impl SwitchWidths {
    pub(super) fn of(ui: &egui::Ui) -> Self {
        let font = theme::font_ui(theme::TYPE_MICRO);
        let labels = mode_labels();
        let labels = [&*labels[0], &*labels[1], &*labels[2]];
        Self {
            buttons: crate::settings_ui::segmented_width(ui, &labels, &font, theme::SPACE_L),
            list: 112.0,
        }
    }

    /// The width it takes in `room`: the buttons, else the list, else it is left out.
    pub fn fit(self, room: f32) -> Option<f32> {
        [self.buttons, self.list].into_iter().find(|w| *w <= room)
    }

    /// The same in a header `bar_w` wide, beside the dock's title and before its close button and
    /// grip.
    pub fn fit_header(self, bar_w: f32) -> Option<f32> {
        self.fit(bar_w - TITLE_ROOM - super::dock::GRIP_W)
    }
}

/// The room for the switch in a canvas dock's header.
pub(super) fn header_room(bar: Rect) -> Rect {
    Rect::from_min_max(
        egui::pos2(bar.left() + TITLE_ROOM, bar.top()),
        egui::pos2(bar.right() - super::dock::GRIP_W, bar.bottom()),
    )
}

/// The output-mode switch at the right end of `room`, never wider than it: three buttons, or a
/// drop-down in a narrow dock. Returns the mode the user picked. Free so the headless tests can click
/// the real control without building an engine; the caller then does [`apply_output_pick`].
pub(super) fn canvas_output_switch_ui(
    ui: &mut egui::Ui,
    settings: &Settings,
    room: Rect,
    id: egui::Id,
) -> Option<OutputMode> {
    let widths = SwitchWidths::of(ui);
    let width = widths.fit(room.width())?;
    let height = theme::control_height_compact();
    let at = Rect::from_min_size(
        egui::pos2(room.right() - width, room.center().y - height / 2.0),
        Vec2::new(width, height),
    );
    let has_vertical = settings.video.vertical.is_some();
    let tips: Vec<String> = OutputMode::ALL
        .iter()
        .map(|mode| {
            if *mode != OutputMode::Landscape && !has_vertical {
                "Turn on the vertical canvas in Settings → Video → Canvas.".to_string()
            } else {
                crate::settings_ui::output_consequence_for(settings, *mode)
            }
        })
        .collect();
    let enabled = [true, has_vertical, has_vertical];
    let selected = OutputMode::ALL
        .iter()
        .position(|mode| *mode == settings.output)
        .unwrap_or(0);
    let mut slot = ui.new_child(egui::UiBuilder::new().id_salt(id).max_rect(at));
    // A header is outside the body it is drawn from.
    slot.set_clip_rect(room.expand(2.0));
    let font = theme::font_ui(theme::TYPE_MICRO);
    let picked = if width >= widths.buttons {
        let detail = format!(", {}", crate::settings_ui::output_sessions_text(settings));
        let labels = mode_labels();
        crate::settings_ui::segmented(
            &mut slot,
            "canvas_output",
            "Output mode",
            Some(&detail),
            &[&labels[0], &labels[1], &labels[2]],
            selected,
            &enabled,
            &[Some(&tips[0]), Some(&tips[1]), Some(&tips[2])],
            font,
            height,
        )
    } else {
        let mut picked = None;
        slot.spacing_mut().interact_size.y = height;
        slot.spacing_mut().button_padding.y = 2.0;
        egui::ComboBox::from_id_salt("canvas_output_list")
            .selected_text(RichText::new(MODES[selected].1).font(font))
            .width(width)
            .show_ui(&mut slot, |ui| {
                ui.spacing_mut().interact_size.y = theme::control_height();
                for (i, (icon, mode)) in MODES.iter().enumerate() {
                    let item = egui::Button::selectable(i == selected, icons::entry(*icon, *mode));
                    let resp = ui.add_enabled(enabled[i], item);
                    if resp.clicked() {
                        picked = Some(i);
                    }
                    resp.on_hover_text(&tips[i])
                        .on_disabled_hover_text(&tips[i]);
                }
            })
            .response
            .on_hover_text("What you record and stream");
        picked
    };
    picked.map(|index| OutputMode::ALL[index])
}

/// Writes an output-mode pick into a draft settings document the way the canvas header must before
/// the engine sees it: the current mode is a no-op, and a mode that needs the vertical canvas is
/// refused while the profile has none. Returns the mode now selected, or `None` when nothing moved.
///
/// [`FerrousApp::set_output_mode`] calls this on the clone it then hands to the engine, so the
/// headless test exercises the same decision and the same write.
pub(super) fn apply_output_pick(settings: &mut Settings, picked: OutputMode) -> Option<OutputMode> {
    if settings.output == picked {
        return None;
    }
    if picked != OutputMode::Landscape && settings.video.vertical.is_none() {
        return None;
    }
    settings.output = picked;
    Some(picked)
}

/// The Sources dock's choice of canvas: two buttons, each a small picture of its canvas's shape with
/// its name and size, under a line saying what they choose. It only returns the new editing canvas;
/// navigation state, not a scene write (the caller repaints). A button that cannot be used says why
/// when pointed at. Free so the headless tests can click the real control.
pub(super) fn canvas_edit_switch_ui(
    ui: &mut egui::Ui,
    mode: OutputMode,
    sizes: ((u32, u32), Option<(u32, u32)>),
    editing_vertical: bool,
) -> Option<bool> {
    let (wide, tall) = sizes;
    // Landscape is the primary in Landscape and Both; Vertical is the primary alone, so the
    // landscape canvas is not composed then. Land a broken Vertical-with-no-canvas profile on
    // the canvas that does exist.
    let wide_on = mode != OutputMode::Vertical || tall.is_none();
    let wide_tip = if wide_on {
        "Move, size, show and hide sources in the wide picture"
    } else {
        "You only stream the vertical picture now. Choose Both above the preview to edit this one."
    };
    let tall_tip = if tall.is_none() {
        "The vertical canvas is off. Turn it on in Settings → Video → Canvas."
    } else if mode == OutputMode::Landscape {
        "Move, size, show and hide sources in the tall picture. It goes out only to vertical destinations."
    } else {
        "Move, size, show and hide sources in the tall picture"
    };
    ui.label(
        RichText::new("You're editing")
            .font(theme::font_ui(theme::TYPE_SECONDARY))
            .color(theme::muted()),
    );
    let mut picked = None;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        let w = ((ui.available_width() - 6.0) / 2.0).floor();
        let (tw, th) = tall.unwrap_or((1080, 1920));
        for (vertical, name, (cw, ch), on, tip) in [
            (false, "Landscape", wide, wide_on, wide_tip),
            (true, "Vertical", (tw, th), tall.is_some(), tall_tip),
        ] {
            let chosen = vertical == editing_vertical;
            if canvas_tile(ui, w, name, (cw, ch), chosen, on, tip).clicked() {
                picked = Some(vertical);
            }
        }
    });
    picked
}

/// One of [`canvas_edit_switch_ui`]'s buttons.
fn canvas_tile(
    ui: &mut egui::Ui,
    width: f32,
    name: &str,
    (cw, ch): (u32, u32),
    chosen: bool,
    enabled: bool,
    tip: &str,
) -> egui::Response {
    let sense = if enabled {
        egui::Sense::click()
    } else {
        egui::Sense::hover()
    };
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(width, 46.0), sense);
    let radius = theme::radius_control();
    let fill = if chosen {
        theme::selected_fill()
    } else if enabled {
        theme::control_fill().lerp_to_gamma(theme::hover_fill(), crate::kit::lit(ui, &resp))
    } else {
        theme::control_fill()
    };
    let p = ui.painter();
    p.rect_filled(rect, radius, fill);
    if chosen {
        let edge = Stroke::new(1.5, theme::accent());
        p.rect_stroke(rect, radius, edge, egui::StrokeKind::Inside);
    }
    if resp.has_focus() {
        p.rect_stroke(rect, radius, theme::focus_ring(), egui::StrokeKind::Inside);
    }
    let (ink, soft) = match (enabled, chosen) {
        (false, _) => (
            theme::disabled(theme::text()),
            theme::disabled(theme::muted()),
        ),
        (_, true) => (theme::text(), theme::accent()),
        _ => (theme::text(), theme::muted()),
    };
    // The canvas's own shape, as large as fits its place.
    let mut x = rect.left() + 10.0;
    if width >= 104.0 {
        let place = 24.0;
        let scale = place / cw.max(ch).max(1) as f32;
        let shape = Rect::from_center_size(
            egui::pos2(x + place / 2.0, rect.center().y),
            Vec2::new(cw as f32 * scale, ch as f32 * scale),
        );
        if chosen {
            p.rect_filled(shape, 2.5, theme::accent());
        } else {
            let edge = Stroke::new(1.5, soft);
            p.rect_stroke(shape, 2.5, edge, egui::StrokeKind::Inside);
        }
        x += place + 9.0;
    }
    let room = rect.right() - x - 6.0;
    let at = |dy: f32| egui::pos2(x, rect.center().y + dy);
    let title = theme::font_display(theme::TYPE_BODY);
    crate::kit::one_line(p, at(-8.5), name, title, ink, room);
    let size = format!("{cw} \u{d7} {ch}");
    crate::kit::one_line(
        p,
        at(9.5),
        &size,
        theme::font_ui(theme::TYPE_MICRO),
        soft,
        room,
    );
    resp.widget_info(|| {
        let label = format!("Edit the {name} canvas");
        egui::WidgetInfo::selected(egui::Role::RadioButton, enabled, chosen, label)
    });
    if enabled && resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    resp.on_hover_text(tip)
}
