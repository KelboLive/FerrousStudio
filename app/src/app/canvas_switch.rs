// Moved verbatim from app/mod.rs (APP-SPLIT-PLAN-2, commit 3).
use super::*;

/// The hover sentence on a canvas header that only echoes the output-mode switch: the Preview
/// dock's copy owns the control (see [`canvas_switch_owner`]).
pub(super) const CANVAS_ECHO_TIP: &str = "Change this in the Preview dock";

/// The three segments' hover text in an echo header: one sentence, on every segment.
pub(super) const CANVAS_ECHO_TIPS: [Option<&str>; 3] = [Some(CANVAS_ECHO_TIP); 3];

/// Which canvas dock's header carries the **live** output-mode switch while `canvas` is drawing:
/// the Preview whenever it is open, otherwise the canvas itself (a vertical-only layout closes the
/// Preview, and that header then owns the control).
///
/// Exactly one open canvas header owns it in every mode, so `Both` never has two live controls for
/// one value. The other header draws [`canvas_output_echo_ui`]: the same `Settings.output`, read
/// from the same settings, with no way to write it back.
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

/// The canvas header's whole output-mode control: the `Landscape · Vertical · Both` segments in
/// their floating area over the header. Returns the mode the user picked, or `None`. Free so the
/// headless tests can click the real control without building an engine; the header calls exactly
/// this and then [`apply_output_pick`].
pub(super) fn canvas_output_switch_ui(
    ui: &mut egui::Ui,
    settings: &Settings,
    bar: Rect,
    id: egui::Id,
) -> Option<OutputMode> {
    canvas_output_control(ui, settings, bar, id, false)
}

/// The read-only echo in the canvas header that does not own the switch: the same segments and the
/// same selected mode, every segment disabled, and one hover sentence saying where the control is.
/// It returns nothing, so it cannot write `Settings.output`; both headers read that one value, so
/// they cannot disagree.
pub(super) fn canvas_output_echo_ui(
    ui: &mut egui::Ui,
    settings: &Settings,
    bar: Rect,
    id: egui::Id,
) {
    let _ = canvas_output_control(ui, settings, bar, id, true);
}

/// [`canvas_output_switch_ui`]'s body; `echo` paints the same control read-only (see
/// [`canvas_output_echo_ui`]).
pub(super) fn canvas_output_control(
    ui: &mut egui::Ui,
    settings: &Settings,
    bar: Rect,
    id: egui::Id,
    echo: bool,
) -> Option<OutputMode> {
    let font = theme::font_ui(theme::TYPE_BODY);
    let labels = ["Landscape", "Vertical", "Both"];
    let width = crate::settings_ui::segmented_width(ui, &labels, &font, theme::SPACE_L);
    let pos = egui::pos2(
        bar.center().x - width / 2.0,
        bar.center().y - theme::control_height() / 2.0,
    );
    let has_vertical = settings.video.vertical.is_some();
    // A live control lists each choice's size; the echo has nothing to choose, so it builds none.
    let sizes: Vec<String> = if echo {
        Vec::new()
    } else {
        OutputMode::ALL
            .iter()
            .map(|mode| {
                if *mode != OutputMode::Landscape && !has_vertical {
                    "Turn on the vertical canvas in Settings → Video → Canvas.".to_string()
                } else {
                    crate::settings_ui::output_consequence_for(settings, *mode)
                }
            })
            .collect()
    };
    let sized_tips: Vec<Option<&str>> = sizes.iter().map(|size| Some(size.as_str())).collect();
    let tips: &[Option<&str>] = if echo { &CANVAS_ECHO_TIPS } else { &sized_tips };
    let enabled = if echo {
        [false, false, false]
    } else {
        [true, has_vertical, has_vertical]
    };
    let selected = OutputMode::ALL
        .iter()
        .position(|mode| *mode == settings.output)
        .unwrap_or(0);
    let detail = format!(", {}", crate::settings_ui::output_sessions_text(settings));
    egui::Area::new(id)
        .fixed_pos(pos)
        // Middle, not Foreground: above the dock body it belongs to, below a modal window
        // (Settings) that may overlap the header.
        .order(egui::Order::Middle)
        .show(ui.ctx(), |ui| {
            ui.set_width(width);
            crate::settings_ui::segmented(
                ui,
                "canvas_header_mode",
                "Output mode",
                Some(&detail),
                &labels,
                selected,
                &enabled,
                tips,
                font.clone(),
                theme::control_height(),
            )
        })
        .inner
        .map(|index| OutputMode::ALL[index])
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

/// The Sources dock's `Editing: Landscape | Vertical` switch. It only returns the new editing
/// canvas; navigation state, not a scene write (the caller repaints). Disabled segments explain
/// themselves through `tips`. Free so the headless tests can click the real control.
pub(super) fn canvas_edit_switch_ui(
    ui: &mut egui::Ui,
    mode: OutputMode,
    has_vertical: bool,
    editing_vertical: bool,
) -> Option<bool> {
    // Landscape is the primary in Landscape and Both; Vertical is the primary alone, so the
    // landscape canvas is not composed then. Land a broken Vertical-with-no-canvas profile on
    // the canvas that does exist.
    let landscape_enabled = mode != OutputMode::Vertical || !has_vertical;
    let vertical_enabled = has_vertical;
    let tips = [
        if !landscape_enabled {
            Some(
                "This profile outputs the 9:16 canvas only. Choose Both in Settings → Stream \
                 to edit the 16:9 one.",
            )
        } else {
            None
        },
        if !vertical_enabled {
            Some(
                "The vertical canvas is off. Turn it on in Settings → Video → Canvas to edit \
                 it.",
            )
        } else if mode == OutputMode::Landscape {
            Some(
                "A vertical destination still uses this canvas. Editing it here changes what \
                 that destination streams.",
            )
        } else {
            None
        },
    ];
    let mut picked = None;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = theme::SPACE_S;
        // The switch says enough by itself when there is no room for both.
        let words = if ui.available_width() > 250.0 {
            "Editing"
        } else {
            ""
        };
        if !words.is_empty() {
            ui.label(
                RichText::new(words)
                    .font(theme::font_ui(theme::TYPE_MICRO))
                    .color(theme::muted()),
            )
            .on_hover_text(
                "Which canvas the eye and the Transform commands edit. The Preview follows it.",
            );
        }
        let selected = usize::from(editing_vertical);
        picked = crate::settings_ui::segmented(
            ui,
            "sources_edit_canvas",
            "Editing canvas",
            None,
            &["Landscape", "Vertical"],
            selected,
            &[landscape_enabled, vertical_enabled],
            &tips,
            theme::font_ui(theme::TYPE_MICRO),
            theme::control_height_compact(),
        )
        .map(|index| index == 1);
    });
    picked
}
