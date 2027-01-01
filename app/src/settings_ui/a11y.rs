//! Settings UI accessibility: screen reader support and keyboard navigation.
//!
//! This file implements accessibility features for the settings UI: screen
//! reader support, keyboard navigation, and focus management. Agents working
//! on accessibility should read this first.
// Moved verbatim from settings_ui.rs (APP-SPLIT-PLAN-2, commit 1).
use super::*;

#[cfg(test)]
mod a11y_tests {
    use super::*;

    fn srgb_linear(byte: u8) -> f64 {
        let channel = byte as f64 / 255.0;
        if channel <= 0.04045 {
            channel / 12.92
        } else {
            ((channel + 0.055) / 1.055).powf(2.4)
        }
    }

    fn luminance(color: egui::Color32) -> f64 {
        let [r, g, b, _] = color.to_srgba_unmultiplied();
        0.2126 * srgb_linear(r) + 0.7152 * srgb_linear(g) + 0.0722 * srgb_linear(b)
    }

    fn ratio(a: egui::Color32, b: egui::Color32) -> f64 {
        let (la, lb) = (luminance(a), luminance(b));
        (la.max(lb) + 0.05) / (la.min(lb) + 0.05)
    }

    /// The composited luminance of `foreground` (with alpha) over an opaque `background`.
    fn over(foreground: egui::Color32, background: egui::Color32) -> f64 {
        let alpha = foreground.a() as f64 / 255.0;
        let [fr, fg, fb, _] = foreground.to_srgba_unmultiplied();
        let [br, bg, bb, _] = background.to_srgba_unmultiplied();
        let r = srgb_linear(fr) * alpha + srgb_linear(br) * (1.0 - alpha);
        let g = srgb_linear(fg) * alpha + srgb_linear(bg) * (1.0 - alpha);
        let b = srgb_linear(fb) * alpha + srgb_linear(bb) * (1.0 - alpha);
        0.2126 * r + 0.7152 * g + 0.0722 * b
    }

    fn ratio_over(
        foreground: egui::Color32,
        tint: egui::Color32,
        background: egui::Color32,
    ) -> f64 {
        let (la, lb) = (luminance(foreground), over(tint, background));
        (la.max(lb) + 0.05) / (la.min(lb) + 0.05)
    }

    #[test]
    fn dialog_text_and_controls_meet_wcag_aa_in_every_style() {
        for palette in theme::PALETTES {
            let backgrounds = [palette.panel, palette.surface];
            for background in backgrounds {
                for (token, color) in [
                    ("text", palette.text),
                    ("muted", palette.muted),
                    ("faint", palette.faint),
                ] {
                    let measured = ratio(color, background);
                    assert!(
                        measured >= 4.5,
                        "{} {} on #{:02x}{:02x}{:02x}: {measured:.2}:1 (AA 4.5)",
                        palette.name,
                        token,
                        background.r(),
                        background.g(),
                        background.b()
                    );
                }
                // The old-value pill is muted text on the surface fill.
                assert!(
                    ratio(palette.muted, palette.surface) >= 4.5,
                    "{} old pill: {:.2}:1",
                    palette.name,
                    ratio(palette.muted, palette.surface)
                );
                // The new-value pill is accent text on the flat surface token.
                assert!(
                    ratio(palette.accent, palette.surface) >= 4.5,
                    "{} new pill: {:.2}:1",
                    palette.name,
                    ratio(palette.accent, palette.surface)
                );
                // The keyboard focus ring and the tab ring need non-text 3:1.
                assert!(
                    ratio(palette.accent, background) >= 3.0,
                    "{} focus ring on #{:02x}{:02x}{:02x}: {:.2}:1",
                    palette.name,
                    background.r(),
                    background.g(),
                    background.b(),
                    ratio(palette.accent, background)
                );
                // Warning text is ink on the panel/card, and on its 10 % warn chip.
                assert!(
                    ratio(theme::warn(), background) >= 4.5,
                    "{} warn on #{:02x}{:02x}{:02x}: {:.2}:1",
                    palette.name,
                    background.r(),
                    background.g(),
                    background.b(),
                    ratio(theme::warn(), background)
                );
                let chip = ratio_over(
                    theme::warn(),
                    theme::warn().linear_multiply(0.10),
                    background,
                );
                assert!(
                    chip >= 4.5,
                    "{} warn chip on #{:02x}{:02x}{:02x}: {chip:.2}:1",
                    palette.name,
                    background.r(),
                    background.g(),
                    background.b()
                );
                assert!(
                    ratio(theme::ok(), background) >= 4.5,
                    "{} ok on #{:02x}{:02x}{:02x}: {:.2}:1",
                    palette.name,
                    background.r(),
                    background.g(),
                    background.b(),
                    ratio(theme::ok(), background)
                );
            }
        }
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum Role {
        Search,
        Tab,
        Text,
        Combo,
        Spin,
        Check,
        Button,
    }

    #[derive(Clone, Copy, Debug)]
    struct Stop {
        tab: &'static str,
        id: &'static str,
        name: &'static str,
        role: Role,
    }

    const fn stop(tab: &'static str, id: &'static str, name: &'static str, role: Role) -> Stop {
        Stop {
            tab,
            id,
            name,
            role,
        }
    }

    /// The static Tab chain. Dynamic lists (hotkey rows, destination cards, Link cards, search
    /// results and pending rows) are one stop each here; at runtime each visible row is its own
    /// focus stop. This table is the pure-testable core and the audit list: a new control must be
    /// added here (and to the per-tab counts below) or it is not in the documented chain.
    const FOCUS_CHAIN: &[Stop] = &[
        // Shared dialog chrome.
        stop("", "dialog.search", "Search", Role::Search),
        stop("", "tab.general", "General", Role::Tab),
        stop("", "tab.stream", "Stream", Role::Tab),
        stop("", "tab.recording", "Recording", Role::Tab),
        stop("", "tab.video", "Video", Role::Tab),
        stop("", "tab.audio", "Audio", Role::Tab),
        stop("", "tab.home", "Home", Role::Tab),
        stop("", "pending.rows", "Pending change rows", Role::Button),
        stop("", "pending.show", "Show pending changes", Role::Button),
        stop(
            "",
            "pending.revert_all",
            "Revert all pending changes",
            Role::Button,
        ),
        stop("", "search.results", "Search results", Role::Button),
        // General.
        stop("general", "ui.theme", "Interface style", Role::Button),
        stop("general", "ui.max_fps", "Window frame rate", Role::Combo),
        stop("general", "ui.ui_scale", "Interface size", Role::Button),
        stop(
            "general",
            "ui.high_contrast",
            "High-contrast colours",
            Role::Check,
        ),
        stop(
            "general",
            "ui.meter_patterns",
            "Colour-blind-friendly level meters",
            Role::Check,
        ),
        stop("general", "ui.preflight", "Pre-flight checks", Role::Check),
        stop(
            "general",
            "ui.eric_dismissed",
            "Eric's warnings and tips",
            Role::Check,
        ),
        stop("general", "ui.eric_animated", "Animate Eric", Role::Check),
        stop("general", "ui.eric_quips", "Eric's quips", Role::Check),
        stop(
            "general",
            "ui.check_updates",
            "Check for updates",
            Role::Check,
        ),
        // Stream (output) tab.
        stop("stream", "preset.select", "Preset", Role::Combo),
        stop("stream", "preset.preview", "Preview changes", Role::Button),
        stop("stream", "stream.service", "Stream service", Role::Combo),
        stop("stream", "stream.server", "Stream server", Role::Text),
        stop("stream", "stream.key", "Stream key", Role::Text),
        stop("stream", "stream.key.show", "Show stream key", Role::Button),
        stop(
            "stream",
            "stream.audio_bitrate_kbps",
            "Stream audio bitrate",
            Role::Spin,
        ),
        stop(
            "stream",
            "stream.audio_track",
            "Stream audio track",
            Role::Combo,
        ),
        stop(
            "stream",
            "stream.encoder.encoder",
            "Stream encoder",
            Role::Combo,
        ),
        stop(
            "stream",
            "stream.encoder.profile",
            "Quality profile",
            Role::Button,
        ),
        stop(
            "stream",
            "stream.encoder.rate_control",
            "Stream rate control",
            Role::Combo,
        ),
        stop(
            "stream",
            "stream.encoder.rate_value",
            "Stream bitrate or quality",
            Role::Spin,
        ),
        stop(
            "stream",
            "stream.encoder.preset",
            "Stream preset",
            Role::Combo,
        ),
        stop(
            "stream",
            "stream.encoder.keyframe",
            "Stream keyframe interval",
            Role::Spin,
        ),
        stop(
            "stream",
            "stream.encoder.b_frames",
            "Stream B-frames",
            Role::Spin,
        ),
        stop(
            "stream",
            "stream.encoder.custom_args",
            "Stream custom FFmpeg options",
            Role::Text,
        ),
        stop(
            "stream",
            "destinations",
            "Stream destinations",
            Role::Button,
        ),
        // Recording.
        stop("recording", "record.folder", "Recording folder", Role::Text),
        stop(
            "recording",
            "record.folder.browse",
            "Browse for recording folder",
            Role::Button,
        ),
        stop(
            "recording",
            "record.filename_format",
            "File name format",
            Role::Text,
        ),
        stop(
            "recording",
            "record.format",
            "Recording format",
            Role::Combo,
        ),
        stop(
            "recording",
            "record.audio_codec",
            "Recording audio codec",
            Role::Combo,
        ),
        stop(
            "recording",
            "record.audio_bitrate",
            "Recording audio bitrate",
            Role::Spin,
        ),
        stop(
            "recording",
            "record.audio_tracks",
            "Recording audio tracks",
            Role::Check,
        ),
        stop("recording", "replay", "Replay buffer", Role::Button),
        stop(
            "recording",
            "replay.with_stream",
            "Start with your stream",
            Role::Check,
        ),
        stop(
            "recording",
            "replay.seconds",
            "Replay buffer length",
            Role::Spin,
        ),
        stop(
            "recording",
            "replay.format",
            "Replay clip format",
            Role::Combo,
        ),
        stop(
            "recording",
            "record.same_as_stream",
            "Use the streaming encoder settings",
            Role::Check,
        ),
        stop(
            "recording",
            "record.presets",
            "Recording presets and benchmark",
            Role::Button,
        ),
        stop(
            "recording",
            "record.encoder.encoder",
            "Recording encoder",
            Role::Combo,
        ),
        stop(
            "recording",
            "record.encoder.profile",
            "Quality profile",
            Role::Button,
        ),
        stop(
            "recording",
            "record.encoder.rate_control",
            "Recording rate control",
            Role::Combo,
        ),
        stop(
            "recording",
            "record.encoder.rate_value",
            "Recording bitrate or quality",
            Role::Spin,
        ),
        stop(
            "recording",
            "record.encoder.preset",
            "Recording preset",
            Role::Combo,
        ),
        stop(
            "recording",
            "record.encoder.keyframe",
            "Recording keyframe interval",
            Role::Spin,
        ),
        stop(
            "recording",
            "record.encoder.b_frames",
            "Recording B-frames",
            Role::Spin,
        ),
        stop(
            "recording",
            "record.encoder.custom_args",
            "Recording custom FFmpeg options",
            Role::Text,
        ),
        // Video.
        stop(
            "video",
            "video.base_width",
            "Canvas resolution width",
            Role::Spin,
        ),
        stop(
            "video",
            "video.base_height",
            "Canvas resolution height",
            Role::Spin,
        ),
        stop(
            "video",
            "video.base_preset",
            "Canvas resolution preset",
            Role::Combo,
        ),
        stop(
            "video",
            "video.output_width",
            "Output resolution width",
            Role::Spin,
        ),
        stop(
            "video",
            "video.output_height",
            "Output resolution height",
            Role::Spin,
        ),
        stop(
            "video",
            "video.output_preset",
            "Output resolution preset",
            Role::Combo,
        ),
        stop("video", "video.fps", "Frame rate", Role::Combo),
        stop("video", "video.vertical", "Vertical canvas", Role::Check),
        stop("video", "video.renderer", "Compositor", Role::Combo),
        stop(
            "video",
            "video.advanced",
            "Advanced rendering",
            Role::Button,
        ),
        stop("video", "cpu_mode", "CPU placement", Role::Button),
        stop("video", "video.gpu_priority", "GPU priority", Role::Check),
        stop(
            "video",
            "video.zero_copy_encoding",
            "Zero-copy encoding",
            Role::Check,
        ),
        stop(
            "video",
            "video.gpu_link_frames",
            "Link pictures on the GPU",
            Role::Check,
        ),
        stop("video", "video.gpu_preview", "GPU preview", Role::Check),
        // Audio.
        stop(
            "audio",
            "audio.desktop_enabled",
            "Desktop audio enabled",
            Role::Check,
        ),
        stop(
            "audio",
            "audio.desktop_device",
            "Desktop audio device",
            Role::Combo,
        ),
        stop(
            "audio",
            "audio.mic_enabled",
            "Microphone enabled",
            Role::Check,
        ),
        stop(
            "audio",
            "audio.mic_device",
            "Microphone device",
            Role::Combo,
        ),
        stop(
            "audio",
            "audio.monitor_device",
            "Monitoring device",
            Role::Combo,
        ),
        stop("audio", "audio.goxlr", "GoXLR channels", Role::Button),
        // Hotkeys.
        stop("hotkeys", "hotkeys.find", "Find a hotkey", Role::Text),
        stop(
            "hotkeys",
            "hotkeys.only_set",
            "Only the ones set",
            Role::Check,
        ),
        stop(
            "hotkeys",
            "hotkeys.groups",
            "Groups of actions",
            Role::Button,
        ),
        stop(
            "hotkeys",
            "hotkeys.set",
            "Set or change the keys",
            Role::Button,
        ),
        stop("hotkeys", "hotkeys.clear", "Clear the keys", Role::Button),
        // Ferrous Link.
        stop("link", "links.rows", "Ferrous Link outputs", Role::Button),
        stop("link", "links.add", "Add Ferrous Link output", Role::Button),
        // Advanced.
        stop("advanced", "ffmpeg_path", "FFmpeg path", Role::Text),
        stop(
            "advanced",
            "ffmpeg.browse",
            "Browse for FFmpeg",
            Role::Button,
        ),
        stop(
            "advanced",
            "remote.enabled",
            "Enable remote control server",
            Role::Check,
        ),
        stop("advanced", "remote.port", "Remote port", Role::Spin),
        stop("advanced", "remote.password", "Remote password", Role::Text),
        stop(
            "advanced",
            "remote.show",
            "Show remote password",
            Role::Button,
        ),
        stop(
            "advanced",
            "remote.allow_network",
            "Allow remote control from the network",
            Role::Check,
        ),
        stop("advanced", "probe.rescan", "Re-scan encoders", Role::Button),
        // Footer last in the Tab chain (it is created after the tab body).
        stop("", "footer.apply", "Apply settings", Role::Button),
        stop("", "footer.ok", "OK", Role::Button),
        stop("", "footer.cancel", "Cancel", Role::Button),
    ];

    fn chain(tab: &str) -> Vec<&'static Stop> {
        FOCUS_CHAIN
            .iter()
            .filter(|stop| stop.tab.is_empty() || stop.tab == tab)
            .collect()
    }

    #[test]
    fn the_focus_chain_is_unique_named_and_counts_are_stable() {
        let mut ids = std::collections::HashSet::new();
        for stop in FOCUS_CHAIN {
            assert!(!stop.name.trim().is_empty(), "{} has no name", stop.id);
            assert!(
                !stop.name.contains('_'),
                "{} leaks an id: {}",
                stop.id,
                stop.name
            );
            for internal in ["drag_value", "text_edit", "combo", "widget", "unknown"] {
                assert!(
                    !stop.name.to_lowercase().contains(internal),
                    "{} announces {internal}: {}",
                    stop.id,
                    stop.name
                );
            }
            assert_ne!(stop.name, stop.id, "{} announces its id", stop.id);
            assert!(ids.insert(stop.id), "{} appears twice", stop.id);
        }
        // Deterministic per-tab lengths: changing the table must update these on purpose.
        assert_eq!(chain("general").len(), 24);
        assert_eq!(chain("stream").len(), 31);
        assert_eq!(chain("recording").len(), 35);
        assert_eq!(chain("video").len(), 29);
        assert_eq!(chain("audio").len(), 20);
        assert_eq!(chain("hotkeys").len(), 19);
        assert_eq!(chain("link").len(), 16);
        assert_eq!(chain("advanced").len(), 22);
    }

    #[test]
    fn pending_rows_read_as_one_sentence() {
        let base = ferrous_core::Settings {
            stream: ferrous_core::StreamSettings {
                encoder: ferrous_core::EncoderSettings {
                    bitrate_kbps: 4500,
                    ..ferrous_core::EncoderSettings::streaming_default()
                },
                ..ferrous_core::StreamSettings::default()
            },
            ..ferrous_core::Settings::default()
        };
        let snapshot = crate::settings_diff::Baseline::capture(&base);
        let mut draft = base.clone();
        draft.stream.encoder.bitrate_kbps = 6000;
        let changes = crate::settings_diff::diff(&snapshot, &draft);
        assert_eq!(changes.len(), 1);
        assert_eq!(
            super::pending::pending_sentence(&changes[0]),
            "Stream bitrate, 4,500 to 6,000 kbps, applies on OK"
        );

        // A keycap value has no shared unit, so both sides keep their full text.
        let base = ferrous_core::Settings {
            hotkeys: vec![ferrous_core::Hotkey {
                keys: "Ctrl+F9".into(),
                action: ferrous_core::HotkeyAction::ToggleRecording,
            }],
            ..ferrous_core::Settings::default()
        };
        let snapshot = crate::settings_diff::Baseline::capture(&base);
        let mut draft = base.clone();
        draft.hotkeys[0].keys = "F9".into();
        let changes = crate::settings_diff::diff(&snapshot, &draft);
        assert_eq!(
            super::pending::pending_sentence(&changes[0]),
            "Start/Stop Recording, Ctrl + F9 to F9, applies on OK"
        );
    }

    #[test]
    fn sample_accessible_names_are_the_field_names() {
        let by_id = |id: &str| {
            FOCUS_CHAIN
                .iter()
                .find(|stop| stop.id == id)
                .map(|stop| stop.name)
                .unwrap_or("")
        };
        assert_eq!(by_id("dialog.search"), "Search");
        assert_eq!(by_id("stream.service"), "Stream service");
        assert_eq!(
            by_id("stream.encoder.rate_value"),
            "Stream bitrate or quality"
        );
        assert_eq!(by_id("record.format"), "Recording format");
        assert_eq!(by_id("video.base_width"), "Canvas resolution width");
        assert_eq!(by_id("video.renderer"), "Compositor");
        assert_eq!(by_id("audio.mic_device"), "Microphone device");
        assert_eq!(by_id("remote.password"), "Remote password");

        let role_of = |id: &str| {
            FOCUS_CHAIN
                .iter()
                .find(|stop| stop.id == id)
                .map(|stop| stop.role)
        };
        assert_eq!(role_of("dialog.search"), Some(Role::Search));
        assert_eq!(role_of("tab.stream"), Some(Role::Tab));
        assert_eq!(role_of("stream.service"), Some(Role::Combo));
        assert_eq!(role_of("stream.server"), Some(Role::Text));
        assert_eq!(role_of("stream.audio_bitrate_kbps"), Some(Role::Spin));
        assert_eq!(role_of("video.gpu_priority"), Some(Role::Check));
        assert_eq!(role_of("footer.apply"), Some(Role::Button));
    }
}
