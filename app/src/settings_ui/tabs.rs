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
    Tab::Video,
    Tab::Audio,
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

pub(super) struct RailGroup {
    pub(super) title: &'static str,
    pub(super) items: &'static [Tab],
}

/// The rail: Home on its own, then SETUP / OUTPUT / SYSTEM. One page at a time; no "More" menu and
/// no third level.
pub(super) const RAIL: &[RailGroup] = &[
    RailGroup {
        title: "",
        items: &[Tab::Home],
    },
    RailGroup {
        title: "SETUP",
        items: &[Tab::General],
    },
    RailGroup {
        title: "OUTPUT",
        items: &[Tab::Stream, Tab::Recording, Tab::Video, Tab::Audio],
    },
    RailGroup {
        title: "SYSTEM",
        items: &[Tab::Hotkeys, Tab::Link, Tab::Advanced],
    },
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
        "instant replay clip save last seconds",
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

    pub(super) fn icon(self) -> theme::SettingsIcon {
        match self {
            Tab::Home => theme::SettingsIcon::Home,
            Tab::General => theme::SettingsIcon::Sliders,
            Tab::Stream => theme::SettingsIcon::Broadcast,
            Tab::Recording => theme::SettingsIcon::Record,
            Tab::Video => theme::SettingsIcon::Monitor,
            Tab::Audio => theme::SettingsIcon::Speaker,
            Tab::Hotkeys => theme::SettingsIcon::Keyboard,
            Tab::Link => theme::SettingsIcon::Link,
            Tab::Advanced => theme::SettingsIcon::Wrench,
        }
    }

    /// One sentence under the title: what this page is for, in the operator's words.
    pub(super) fn subtitle(self) -> &'static str {
        match self {
            Tab::Home => "This PC at a glance. Change anything here, or open a page for the details.",
            Tab::General => "Look, size and the checks that run before you go live.",
            Tab::Stream => "Where it goes, how it is encoded, and which audio track it carries.",
            Tab::Recording => "What lands on disk: the recording, the encoder it shares with Stream, and the replay buffer.",
            Tab::Video => "The canvas everything is composed on, and the size the encoder receives.",
            Tab::Audio => "Desktop, microphone and monitoring devices.",
            Tab::Hotkeys => "Global shortcuts, and whether Windows accepted each chord.",
            Tab::Link => "Send this PC's video and audio to another Ferrous Studio on the network.",
            Tab::Advanced => "FFmpeg, remote control, plugins and the encoder scan.",
        }
    }

    /// The page's real sections, if it has any. Only these two pages draw a sub-nav; everything
    /// else is one flat field grid.
    pub(super) fn sections(self) -> &'static [&'static str] {
        match self {
            Tab::Video => &["Canvas", "Output", "Compositor", "Performance"],
            Tab::Recording => &["Recording", "Stream", "Replay"],
            _ => &[],
        }
    }

    /// Which sub-nav section a search result / pending row belongs to, so a jump opens the section
    /// that actually contains the control.
    pub(super) fn section_for_path(self, path: &str) -> Option<usize> {
        match self {
            Tab::Video => {
                if path.starts_with("video.output") {
                    Some(1)
                } else if path.starts_with("video.renderer") {
                    Some(2)
                } else if path.starts_with("video.gpu")
                    || path.starts_with("video.zero_copy")
                    || path.starts_with("video.link_frames")
                    || path.starts_with("cpu_mode")
                {
                    Some(3)
                } else if path.starts_with("video.") {
                    Some(0)
                } else {
                    None
                }
            }
            Tab::Recording => {
                if path.starts_with("replay.") {
                    Some(2)
                } else if path.starts_with("record.same_as_stream")
                    || path.starts_with("record.encoder")
                {
                    Some(1)
                } else if path.starts_with("record.") || path.starts_with("recording_presets") {
                    Some(0)
                } else {
                    None
                }
            }
            _ => None,
        }
    }
}

pub(super) fn tab_name(t: Tab) -> &'static str {
    t.label()
}

/// Every setting as `(name, tab key, extra search words)`, for the command palette.
pub fn index() -> Vec<(&'static str, &'static str, &'static str)> {
    INDEX.iter().map(|(n, t, w)| (*n, t.key(), *w)).collect()
}
