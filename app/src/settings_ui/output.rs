// Moved verbatim from settings_ui.rs (APP-SPLIT-PLAN-2, commit 1).
use super::*;

/// The consequence line under the output switch: the canvas (or canvases) this mode outputs and
/// the encoder sessions a start opens. `Both` without a vertical canvas is one session because the
/// engine has nothing to compose a companion from.
pub(crate) fn output_consequence(settings: &Settings) -> String {
    output_consequence_for(settings, settings.output)
}

/// [`output_consequence`] for a mode the profile does not have yet (the Controls switch's hovers
/// preview each mode without cloning the profile).
pub(crate) fn output_consequence_for(settings: &Settings, mode: OutputMode) -> String {
    let size = |w: u32, h: u32| format!("{w} × {h}");
    let (bw, bh) = (settings.video.base_width, settings.video.base_height);
    match mode {
        OutputMode::Landscape => format!("{} · 1 session", size(bw, bh)),
        OutputMode::Vertical => match settings.video.vertical {
            Some((w, h)) => format!("{} · 1 session", size(w, h)),
            None => "No vertical canvas · 1 session".to_string(),
        },
        OutputMode::Both => match settings.video.vertical {
            Some((w, h)) => format!("{} + {} · 2 sessions", size(bw, bh), size(w, h)),
            None => format!("{} · 1 session", size(bw, bh)),
        },
    }
}

/// The short name of a mode, for a toast or a control row (`Landscape`, not `Landscape (16:9)`).
pub(crate) fn output_mode_name(mode: OutputMode) -> &'static str {
    match mode {
        OutputMode::Landscape => "Landscape",
        OutputMode::Vertical => "Vertical",
        OutputMode::Both => "Both",
    }
}

/// Output sessions a start opens right now: `Both` needs a vertical canvas for its second one.
pub(crate) fn output_session_count(settings: &Settings) -> usize {
    match settings.output {
        OutputMode::Both if settings.video.vertical.is_some() => 2,
        _ => 1,
    }
}

/// `1 session` / `2 sessions`: the switch's accessible-name detail and the Controls toast.
pub(crate) fn output_sessions_text(settings: &Settings) -> String {
    let count = output_session_count(settings);
    format!("{count} session{}", if count == 1 { "" } else { "s" })
}

/// The Controls switch's toast. While an output is live the engine keeps it on the canvas it
/// started on, so the only true sentence is that the choice takes effect on the next start.
pub(crate) fn output_apply_toast(settings: &Settings, mode: OutputMode, live: bool) -> String {
    if live {
        format!(
            "Output: {} · takes effect on the next start",
            output_mode_name(mode)
        )
    } else {
        format!(
            "Output: {} · {}",
            output_mode_name(mode),
            output_consequence_for(settings, mode)
        )
    }
}

/// One sentence of plain language for the selected mode. `Vertical`'s is the exact promise the
/// engine keeps: the horizontal canvas is not composed, so it is not an output.
pub(super) fn output_sentence(mode: OutputMode) -> &'static str {
    match mode {
        OutputMode::Landscape => {
            "Landscape records and streams the 16:9 canvas; a vertical destination still uses the \
             9:16 one."
        }
        OutputMode::Vertical => {
            "Vertical records and streams the 9:16 canvas only; the horizontal canvas is not \
             composed."
        }
        OutputMode::Both => {
            "Both writes the 16:9 picture and its 9:16 companion, in two encoder sessions."
        }
    }
}

/// Whether the selected mode cannot start without `video.vertical`: `Vertical` is the primary
/// canvas itself, and `Both` needs it for the companion. The engine refuses both at start, so the
/// page offers the fix rather than letting Go Live fail.
pub(super) fn output_needs_vertical(settings: &Settings) -> bool {
    settings.output != OutputMode::Landscape && settings.video.vertical.is_none()
}
