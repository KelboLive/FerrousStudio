//! Output settings page.
//!
//! This module handles output settings page.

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

#[cfg(test)]
mod output_mode_tests {
    use super::*;
    use crate::settings_diff::{diff, Baseline};

    fn settings(mode: OutputMode, vertical: Option<(u32, u32)>) -> Settings {
        let mut s = Settings {
            output: mode,
            ..Settings::default()
        };
        s.video.base_width = 1920;
        s.video.base_height = 1080;
        s.video.vertical = vertical;
        s
    }

    /// The consequence under the switch is exactly the canvas (or canvases) the engine outputs and
    /// the sessions it opens, so a user can see the cost before pressing Go Live.
    #[test]
    fn the_consequence_names_each_canvas_and_the_session_count() {
        let sizes = [
            (OutputMode::Landscape, None, "1920 × 1080 · 1 session"),
            (
                OutputMode::Vertical,
                Some((1080, 1920)),
                "1080 × 1920 · 1 session",
            ),
            (
                OutputMode::Both,
                Some((1080, 1920)),
                "1920 × 1080 + 1080 × 1920 · 2 sessions",
            ),
        ];
        for (mode, vertical, want) in sizes {
            assert_eq!(output_consequence(&settings(mode, vertical)), want);
            assert!(
                !output_needs_vertical(&settings(mode, vertical)),
                "{mode:?}"
            );
        }

        // Without the vertical canvas, Vertical has no canvas at all and Both has only one, so
        // both say so and offer the inline fix instead of showing a second canvas that will not
        // exist.
        let no_vertical = settings(OutputMode::Vertical, None);
        assert_eq!(
            output_consequence(&no_vertical),
            "No vertical canvas · 1 session"
        );
        assert!(output_needs_vertical(&no_vertical));
        let both = settings(OutputMode::Both, None);
        assert_eq!(output_consequence(&both), "1920 × 1080 · 1 session");
        assert!(output_needs_vertical(&both));
        // Landscape never needs it: the vertical canvas is not part of that output.
        assert!(!output_needs_vertical(&settings(
            OutputMode::Landscape,
            None
        )));
    }

    /// The plain sentence is per mode, and Vertical's is the engine's own promise word for word.
    #[test]
    fn the_sentence_explains_the_selected_mode() {
        assert_eq!(
            output_sentence(OutputMode::Vertical),
            "Vertical records and streams the 9:16 canvas only; the horizontal canvas is not composed."
        );
        for mode in OutputMode::ALL {
            let sentence = output_sentence(mode);
            assert!(sentence.ends_with('.'), "{mode:?}");
            assert!(!sentence.contains("  "), "{mode:?}");
        }
        assert_ne!(
            output_sentence(OutputMode::Landscape),
            output_sentence(OutputMode::Both)
        );
    }

    /// Changing the mode is one pending row in Stream, with the encoder cost chip, whatever else
    /// the profile says; that is the row the spec asks the panel to show.
    #[test]
    fn changing_the_mode_is_one_stream_row_that_recreates_the_encoder() {
        let base = Settings::default();
        let mut live = base.clone();
        live.output = OutputMode::Both;
        let changes = diff(&Baseline::capture(&base), &live);
        assert_eq!(changes.len(), 1, "{changes:#?}");
        let change = &changes[0];
        assert_eq!(change.key_path, "output");
        assert_eq!(change.label, "Output mode");
        assert_eq!(change.section, crate::settings_diff::Section::Stream);
        assert_eq!(change.before.text, "Landscape (16:9)");
        assert_eq!(change.after.text, "Both (one of each)");
        assert_eq!(
            change.cost.map(|cost| cost.label()),
            Some("recreates the encoder on the next start")
        );
    }
}

#[cfg(test)]
mod output_switch_tests {
    use super::*;

    fn settings(mode: OutputMode, vertical: Option<(u32, u32)>) -> Settings {
        let mut s = Settings {
            output: mode,
            ..Settings::default()
        };
        s.video.base_width = 1920;
        s.video.base_height = 1080;
        s.video.vertical = vertical;
        s
    }

    /// The Controls switch's toast: idle says exactly what the mode outputs; live never claims the
    /// running stream changed shape.
    #[test]
    fn the_toast_is_honest_about_a_live_output() {
        let vertical = settings(OutputMode::Vertical, Some((1080, 1920)));
        assert_eq!(
            output_apply_toast(&vertical, OutputMode::Vertical, false),
            "Output: Vertical · 1080 × 1920 · 1 session"
        );
        assert_eq!(
            output_apply_toast(&vertical, OutputMode::Vertical, true),
            "Output: Vertical · takes effect on the next start"
        );
        let both = settings(OutputMode::Both, Some((1080, 1920)));
        assert_eq!(
            output_apply_toast(&both, OutputMode::Both, false),
            "Output: Both · 1920 × 1080 + 1080 × 1920 · 2 sessions"
        );
        let landscape = settings(OutputMode::Landscape, None);
        assert_eq!(
            output_apply_toast(&landscape, OutputMode::Landscape, false),
            "Output: Landscape · 1920 × 1080 · 1 session"
        );
    }

    /// The accessible name the switch reports: the active label plus the real session count (Both
    /// without a vertical canvas is one session, because there is nothing to compose the second
    /// from).
    #[test]
    fn the_accessible_detail_counts_the_sessions_the_start_would_open() {
        let modes = [
            (OutputMode::Landscape, None, "1 session"),
            (OutputMode::Vertical, Some((1080, 1920)), "1 session"),
            (OutputMode::Both, Some((1080, 1920)), "2 sessions"),
            (OutputMode::Both, None, "1 session"),
        ];
        for (mode, vertical, want) in modes {
            let s = settings(mode, vertical);
            assert_eq!(output_sessions_text(&s), want, "{mode:?}");
            assert_eq!(
                output_session_count(&s),
                if want == "2 sessions" { 2 } else { 1 },
                "{mode:?}"
            );
        }
        // The two states the spec names, as the assembled accessible name.
        let vertical = settings(OutputMode::Vertical, Some((1080, 1920)));
        assert_eq!(
            format!(
                "Output mode: {}, {}",
                output_mode_name(vertical.output),
                output_sessions_text(&vertical)
            ),
            "Output mode: Vertical, 1 session"
        );
        let both = settings(OutputMode::Both, Some((1080, 1920)));
        assert_eq!(
            format!(
                "Output mode: {}, {}",
                output_mode_name(both.output),
                output_sessions_text(&both)
            ),
            "Output mode: Both, 2 sessions"
        );
        assert_eq!(output_mode_name(OutputMode::Landscape), "Landscape");
        assert_eq!(output_mode_name(OutputMode::Vertical), "Vertical");
        assert_eq!(output_mode_name(OutputMode::Both), "Both");
    }

    /// A mode the Controls switch shows sizes for must preview that mode's consequence, not the
    /// profile's current one.
    #[test]
    fn the_hover_previews_each_mode() {
        let s = settings(OutputMode::Landscape, Some((1080, 1920)));
        assert_eq!(
            output_consequence_for(&s, OutputMode::Both),
            "1920 × 1080 + 1080 × 1920 · 2 sessions"
        );
        assert_eq!(
            output_consequence_for(&s, OutputMode::Vertical),
            "1080 × 1920 · 1 session"
        );
    }
}
