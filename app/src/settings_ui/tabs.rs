//! Settings tab management.
//!
//! This module handles settings tab management.

// Moved verbatim from settings_ui.rs (APP-SPLIT-PLAN-2, commit 1).
use super::*;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Tab {
    Home,
    General,
    Stream,
    Recording,
    Video,
    Audio,
    Hotkeys,
    Link,
    Advanced,
}

/// Every page, in rail order. The mapping test walks this and the old tabs, so nothing can be
/// orphaned by a rename.
pub(super) const TAB_ORDER: &[Tab] = &[
    Tab::Home,
    Tab::General,
    Tab::Stream,
    Tab::Recording,
    Tab::Audio,
    Tab::Video,
    Tab::Hotkeys,
    Tab::Link,
    Tab::Advanced,
];

/// The old horizontal strip's tabs. Kept as a named list so the mapping test can prove each one is
/// still reachable from a rail item.
#[cfg(test)]
pub(super) const OLD_TABS: &[Tab] = &[
    Tab::General,
    Tab::Stream,
    Tab::Recording,
    Tab::Video,
    Tab::Audio,
    Tab::Hotkeys,
    Tab::Link,
    Tab::Advanced,
];

/// Everything worth finding in Settings, for the search box:
/// (what the setting is called, where it lives, extra words people might type).
pub(super) const INDEX: &[(&str, Tab, &str)] = &[
    (
        "Interface style",
        Tab::General,
        "theme colours appearance look dark light skin graphite glass broadcast",
    ),
    (
        "Panel style",
        Tab::General,
        "glass blur translucent transparency frosted",
    ),
    (
        "Window frame rate",
        Tab::General,
        "fps cap limit redraw refresh 60 120 144 240 gpu",
    ),
    (
        "Interface size and zoom",
        Tab::General,
        "accessibility bigger smaller text scale ctrl",
    ),
    (
        "High-contrast colours",
        Tab::General,
        "accessibility contrast low vision black white",
    ),
    (
        "Colour-blind-friendly level meters",
        Tab::General,
        "accessibility colorblind red green hatch",
    ),
    (
        "Check for problems before starting",
        Tab::General,
        "preflight warning helper muted problems",
    ),
    (
        "Check for updates",
        Tab::General,
        "upgrade newer version release github network startup",
    ),
    (
        "Stream service and server",
        Tab::Stream,
        "twitch youtube tiktok rtmp srt whip url",
    ),
    ("Stream key", Tab::Stream, "password secret"),
    (
        "Streaming encoder and bitrate",
        Tab::Stream,
        "quality cbr nvenc x264 upload",
    ),
    (
        "Multistream destinations",
        Tab::Stream,
        "extra second simulcast restream",
    ),
    (
        "Recording folder",
        Tab::Recording,
        "save location path videos directory",
    ),
    ("File name format", Tab::Recording, "naming date time"),
    ("Recording format", Tab::Recording, "mkv mp4 mov container"),
    (
        "Audio tracks",
        Tab::Recording,
        "multitrack separate mic desktop",
    ),
    (
        "Replay buffer",
        Tab::Recording,
        "instant replay clip save last seconds automatic start with stream",
    ),
    (
        "Recording presets and benchmark",
        Tab::Recording,
        "quality profile best settings compare test",
    ),
    (
        "Recording encoder",
        Tab::Recording,
        "nvenc quality crf hevc av1",
    ),
    (
        "Canvas and output resolution",
        Tab::Video,
        "base size 1080p 1440p 4k scale",
    ),
    (
        "Output mode",
        Tab::Stream,
        "landscape vertical both 9:16 16:9 sessions tiktok shorts reels multistream",
    ),
    ("Frame rate", Tab::Video, "fps 30 60 120 144"),
    (
        "Renderer (GPU or CPU)",
        Tab::Video,
        "compositor gpu cpu graphics",
    ),
    (
        "Vertical canvas",
        Tab::Video,
        "tiktok shorts reels 9:16 portrait",
    ),
    ("GPU priority", Tab::Video, "lag latency game priority"),
    (
        "Zero-copy encoding",
        Tab::Video,
        "nvenc gpu encoder zero copy in-process ffmpeg pipe",
    ),
    (
        "GPU preview",
        Tab::Video,
        "preview gpu shared device window copy readback experimental",
    ),
    (
        "Desktop and microphone devices",
        Tab::Audio,
        "input output speaker wasapi",
    ),
    ("Audio delay (sync offset)", Tab::Audio, "lip sync latency"),
    ("Hotkeys", Tab::Hotkeys, "shortcut keyboard keys bind"),
    (
        "Ferrous Link",
        Tab::Link,
        "send receive network lan second pc teleport",
    ),
    (
        "CPU placement (X3D)",
        Tab::Video,
        "affinity x3d ryzen frequency ccd cpu pin game scheduler",
    ),
    (
        "FFmpeg path",
        Tab::Advanced,
        "ffmpeg.exe encoder binary location",
    ),
    (
        "Remote control (obs-websocket)",
        Tab::Advanced,
        "stream deck touch portal streamer.bot port password",
    ),
    ("Plugins", Tab::Advanced, "dll extension"),
    (
        "Encoders on this PC",
        Tab::Advanced,
        "scan test hardware nvenc amf qsv",
    ),
];

/// The icon and colour of a page by its key, for the command palette.
pub(crate) fn tab_look(key: &str) -> (crate::icons::Icon, egui::Color32) {
    Tab::from_key(key).look()
}

impl Tab {
    pub(super) fn key(self) -> &'static str {
        match self {
            Tab::Home => "home",
            Tab::General => "general",
            Tab::Stream => "stream",
            Tab::Recording => "recording",
            Tab::Video => "video",
            Tab::Audio => "audio",
            Tab::Hotkeys => "hotkeys",
            Tab::Link => "link",
            Tab::Advanced => "advanced",
        }
    }

    pub(super) fn from_key(k: &str) -> Self {
        TAB_ORDER
            .iter()
            .copied()
            .find(|t| t.key() == k)
            .unwrap_or(Tab::Home)
    }

    pub(super) fn label(self) -> &'static str {
        match self {
            Tab::Home => "Home",
            Tab::General => "General",
            Tab::Stream => "Stream",
            Tab::Recording => "Recording",
            Tab::Video => "Video",
            Tab::Audio => "Audio",
            Tab::Hotkeys => "Hotkeys",
            Tab::Link => "Ferrous Link",
            Tab::Advanced => "Advanced",
        }
    }

    pub(super) fn look(self) -> (crate::icons::Icon, egui::Color32) {
        use crate::icons::Icon;
        use theme::hue;
        match self {
            Tab::Home => (Icon::Home, theme::accent()),
            Tab::General => (Icon::Gear, hue::grey()),
            Tab::Stream => (Icon::Broadcast, theme::live()),
            Tab::Recording => (Icon::Record, hue::pink()),
            Tab::Video => (Icon::Studio, hue::blue()),
            Tab::Audio => (Icon::Speaker, hue::cyan()),
            Tab::Hotkeys => (Icon::Keyboard, hue::amber()),
            Tab::Link => (Icon::Link, hue::teal()),
            Tab::Advanced => (Icon::Wrench, hue::violet()),
        }
    }

    /// One sentence under the title: what this page is for, in the operator's words.
    pub(super) fn subtitle(self) -> &'static str {
        match self {
            Tab::Home => "This PC at a glance.",
            Tab::General => "How Ferrous Studio looks and behaves.",
            Tab::Stream => "Where you go live and how good it looks.",
            Tab::Recording => "Where your videos are saved, and how good they look.",
            Tab::Video => "Picture size, frame rate and performance.",
            Tab::Audio => "Your microphone, speakers and headphones.",
            Tab::Hotkeys => "Control everything without leaving your game.",
            Tab::Link => "Send your picture to another PC over your network.",
            Tab::Advanced => "Remote control, encoders and files.",
        }
    }
}

/// Every setting as `(name, tab key, extra search words)`, for the command palette.
pub fn index() -> Vec<(&'static str, &'static str, &'static str)> {
    INDEX.iter().map(|(n, t, w)| (*n, t.key(), *w)).collect()
}

#[cfg(test)]
pub(super) fn tab_name(t: Tab) -> &'static str {
    t.label()
}
