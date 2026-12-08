//! Honest streaming/recording presets.
//!
//! Each preset is a pure function: it clones a [`Settings`], sets exactly the fields it declares
//! (`fields`), and leaves everything else alone. The Settings dialog applies a preset to its
//! **draft**, so the pending-changes panel shows every row before anything reaches the engine or the
//! profile. A preset never touches the audio devices, the recording folder, hotkeys, Link outputs or
//! the interface: those are the operator's, not a platform's.
//!
//! Numbers come from the owner's brief and from `docs/GUIDE.md` (§7 streaming: keep the bitrate under
//! about 80 % of the upload speed; §6 recording: MKV is the safe container). Each preset cites its
//! source in `source` (shown on hover) and in the comment above it.

use ferrous_core::{RateControl, RecordingFormat, Settings};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Platform {
    Twitch,
    YouTube,
    Recording,
}

impl Platform {
    pub fn label(self) -> &'static str {
        match self {
            Self::Twitch => "Twitch",
            Self::YouTube => "YouTube",
            Self::Recording => "Recording",
        }
    }
}

pub struct Preset {
    pub id: &'static str,
    pub name: &'static str,
    pub platform: Platform,
    /// One line, shown under the chooser: the numbers and the reason.
    pub summary: &'static str,
    /// Where the numbers come from, shown on hover and in `docs/SETTINGS-PRESETS.md`.
    pub source: &'static str,
    /// Every leaf this preset writes. Tests diff a pre-preset baseline against the applied result
    /// and require exactly this set, nothing more.
    pub fields: &'static [&'static str],
    /// Whether the preset needs a hardware encoder to keep up (only 1440p60 does).
    pub needs_hardware: bool,
    apply: fn(&mut Settings),
}

impl Preset {
    /// The preset applied to a copy of `current`. Pure: `current` is never modified.
    pub fn applied(&self, current: &Settings) -> Settings {
        let mut next = current.clone();
        (self.apply)(&mut next);
        next
    }

    /// Inline warning for the preset row. `hardware` is `Some(true|false)` once the encoder probe
    /// has finished, and `None` while it is still running or failed (the check is a known gap).
    ///
    /// The 1440p rule is not hand-written here: the capability model
    /// (`ferrous_core::capability`) says whether the encoder the profile would actually stream with
    /// keeps up with 1440p60, and its reason (which names the evidence) is what the row shows.
    pub fn warning(&self, current: &Settings, hardware: Option<bool>) -> Option<String> {
        if !self.needs_hardware {
            return None;
        }
        if hardware == Some(false) {
            return Some(
                "No hardware encoder passed the test on this PC; 1440p60 at 18,000 kbps will drop \
                 frames with software encoding."
                    .to_string(),
            );
        }
        // What the profile would stream with: presets never change the encoder, so this is the
        // operator's own choice and the model must judge that, not the probe's suggestion.
        let encoder = current.stream.encoder.encoder.as_str();
        let verdict = ferrous_core::capability::encoder_capability(encoder, 2560, 1440, 60);
        match verdict.reason() {
            Some(reason) => Some(format!("1440p60 at 18,000 kbps with {encoder}: {reason}")),
            None if hardware.is_none() => Some(
                "The encoder check hasn't finished; 1440p60 needs a hardware encoder. \
                 Re-scan in Advanced if this stays unknown."
                    .to_string(),
            ),
            None => None,
        }
    }
}

pub fn all() -> &'static [Preset] {
    PRESETS
}

pub fn find(id: &str) -> Option<&'static Preset> {
    PRESETS.iter().find(|preset| preset.id == id)
}

pub static PRESETS: &[Preset] = &[
    Preset {
        id: "twitch_1080p60",
        name: "Twitch 1080p60",
        platform: Platform::Twitch,
        summary: "1080p60 at 6,000 kbps, CBR, 2 s keyframes - Twitch's own guidance.",
        source: "Twitch streaming guidance; docs/GUIDE.md §7 (stay under ~80% of upload).",
        fields: &[
            "video.base_width",
            "video.base_height",
            "video.output_width",
            "video.output_height",
            "video.fps",
            "stream.service",
            "stream.server",
            "stream.encoder.bitrate_kbps",
            "stream.encoder.rate_control",
            "stream.encoder.keyframe_interval_secs",
        ],
        needs_hardware: false,
        // Twitch's own guidance: 1080p60 at 6000 kbps, CBR, 2 s keyframes. GUIDE §7: keep the
        // bitrate under about 80% of the upload speed.
        apply: |s| {
            s.stream.service = "Twitch".into();
            s.stream.server = "rtmp://live.twitch.tv/app".into();
            s.stream.encoder.bitrate_kbps = 6000;
            s.stream.encoder.rate_control = RateControl::Cbr;
            s.stream.encoder.keyframe_interval_secs = 2;
            s.video.base_width = 1920;
            s.video.base_height = 1080;
            s.video.output_width = 1920;
            s.video.output_height = 1080;
            s.video.fps = 60;
        },
    },
    Preset {
        id: "twitch_936p60",
        name: "Twitch 936p60",
        platform: Platform::Twitch,
        summary:
            "936p60 at 4,500 kbps, CBR, 2 s keyframes - the rate that fits non-partner channels.",
        source: "Twitch non-partner guidance (936p, 4500 kbps); docs/GUIDE.md §7.",
        fields: &[
            "video.base_width",
            "video.base_height",
            "video.output_width",
            "video.output_height",
            "video.fps",
            "stream.service",
            "stream.server",
            "stream.encoder.bitrate_kbps",
            "stream.encoder.rate_control",
            "stream.encoder.keyframe_interval_secs",
        ],
        needs_hardware: false,
        // 936p is Twitch's non-partner cap (1664x936), 60 fps at 4500 kbps; GUIDE §7 still applies
        // the 80% upload rule. The canvas stays 1080p so the output scales down.
        apply: |s| {
            s.stream.service = "Twitch".into();
            s.stream.server = "rtmp://live.twitch.tv/app".into();
            s.stream.encoder.bitrate_kbps = 4500;
            s.stream.encoder.rate_control = RateControl::Cbr;
            s.stream.encoder.keyframe_interval_secs = 2;
            s.video.base_width = 1920;
            s.video.base_height = 1080;
            s.video.output_width = 1664;
            s.video.output_height = 936;
            s.video.fps = 60;
        },
    },
    Preset {
        id: "youtube_1080p60",
        name: "YouTube 1080p60",
        platform: Platform::YouTube,
        summary: "1080p60 at 9,000 kbps, CBR, 2 s keyframes - YouTube's recommended upload rate.",
        source: "YouTube recommended upload encoding settings; docs/GUIDE.md §7.",
        fields: &[
            "video.base_width",
            "video.base_height",
            "video.output_width",
            "video.output_height",
            "video.fps",
            "stream.service",
            "stream.server",
            "stream.encoder.bitrate_kbps",
            "stream.encoder.rate_control",
            "stream.encoder.keyframe_interval_secs",
        ],
        needs_hardware: false,
        // YouTube's recommended 1080p60 upload rate (9000 kbps), CBR, 2 s keyframes; GUIDE §7's
        // upload-speed rule applies.
        apply: |s| {
            s.stream.service = "YouTube (RTMPS)".into();
            s.stream.server = "rtmps://a.rtmps.youtube.com:443/live2".into();
            s.stream.encoder.bitrate_kbps = 9000;
            s.stream.encoder.rate_control = RateControl::Cbr;
            s.stream.encoder.keyframe_interval_secs = 2;
            s.video.base_width = 1920;
            s.video.base_height = 1080;
            s.video.output_width = 1920;
            s.video.output_height = 1080;
            s.video.fps = 60;
        },
    },
    Preset {
        id: "youtube_1440p60",
        name: "YouTube 1440p60",
        platform: Platform::YouTube,
        summary:
            "1440p60 at 18,000 kbps, CBR, 2 s keyframes - YouTube 1440p; needs a hardware encoder.",
        source:
            "YouTube recommended upload encoding settings; docs/GUIDE.md §6/§7 (hardware encoders).",
        fields: &[
            "video.base_width",
            "video.base_height",
            "video.output_width",
            "video.output_height",
            "video.fps",
            "stream.service",
            "stream.server",
            "stream.encoder.bitrate_kbps",
            "stream.encoder.rate_control",
            "stream.encoder.keyframe_interval_secs",
        ],
        needs_hardware: true,
        // YouTube's 1440p60 rate (18000 kbps). GUIDE §6: hardware encoders use the graphics card
        // and software (x264) competes with the game; 1440p60 is not realistic on x264.
        apply: |s| {
            s.stream.service = "YouTube (RTMPS)".into();
            s.stream.server = "rtmps://a.rtmps.youtube.com:443/live2".into();
            s.stream.encoder.bitrate_kbps = 18_000;
            s.stream.encoder.rate_control = RateControl::Cbr;
            s.stream.encoder.keyframe_interval_secs = 2;
            s.video.base_width = 2560;
            s.video.base_height = 1440;
            s.video.output_width = 2560;
            s.video.output_height = 1440;
            s.video.fps = 60;
        },
    },
    Preset {
        id: "record_hq",
        name: "Record only, high quality",
        platform: Platform::Recording,
        summary: "CQ/quality with a 40 Mbps cap, MKV, at the current canvas - GUIDE's high-quality recording profile.",
        source: "docs/GUIDE.md §6 (MKV is crash-safe; quality profiles; hardware encoders).",
        fields: &[
            "record.same_as_stream",
            "record.format",
            "record.encoder.rate_control",
            "record.encoder.bitrate_kbps",
            "record.encoder.quality",
        ],
        needs_hardware: false,
        // GUIDE §6: MKV survives a crash; the high-quality recording profile is CQ/quality-based.
        // 40 Mbps is the guide's near-lossless 1080p60 range for recordings. The encoder itself is
        // left alone: the machine's working encoder is the operator's choice.
        apply: |s| {
            s.record.same_as_stream = false;
            s.record.format = RecordingFormat::Mkv;
            s.record.encoder.rate_control = RateControl::Quality;
            s.record.encoder.bitrate_kbps = 40_000;
            s.record.encoder.quality = 20;
        },
    },
];

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings_diff::{diff, Baseline};
    use ferrous_core::{Hotkey, HotkeyAction, LinkOutputSettings, Settings};
    use std::path::PathBuf;

    /// A settings document that differs from every preset's declared values, plus unrelated fields
    /// that must stay untouched.
    fn baseline() -> Settings {
        let mut s = Settings::default();
        s.stream.service = "Custom".into();
        s.stream.server = "rtmp://example.invalid/app".into();
        s.stream.encoder.bitrate_kbps = 1234;
        s.stream.encoder.rate_control = RateControl::Vbr;
        s.stream.encoder.keyframe_interval_secs = 7;
        s.video.base_width = 1280;
        s.video.base_height = 720;
        s.video.output_width = 1280;
        s.video.output_height = 720;
        s.video.fps = 30;
        s.record.same_as_stream = true;
        s.record.format = RecordingFormat::Mp4;
        s.record.encoder.rate_control = RateControl::Cbr;
        s.record.encoder.bitrate_kbps = 1111;
        s.record.encoder.quality = 30;
        s.audio.mic_device = Some("Some Microphone".into());
        s.audio.mic_volume = 0.42;
        s.record.folder = PathBuf::from(r"D:\Captures\Preset Test");
        s.hotkeys.push(Hotkey {
            keys: "F9".into(),
            action: HotkeyAction::ToggleRecording,
        });
        s.links.push(LinkOutputSettings::default());
        s.ui.theme = "broadcast".into();
        s
    }

    fn changed_paths(before: &Settings, after: &Settings) -> Vec<String> {
        let mut paths: Vec<String> = diff(&Baseline::capture(before), after)
            .iter()
            .flat_map(|change| change.paths.clone())
            .collect();
        paths.sort();
        paths.dedup();
        paths
    }

    fn declared(preset: &Preset) -> Vec<String> {
        let mut paths: Vec<String> = preset
            .fields
            .iter()
            .map(|path| (*path).to_string())
            .collect();
        paths.sort();
        paths
    }

    #[test]
    fn every_preset_sets_exactly_its_declared_fields() {
        let before = baseline();
        for preset in all() {
            let after = preset.applied(&before);
            assert_eq!(
                changed_paths(&before, &after),
                declared(preset),
                "{} changed more or less than it declares",
                preset.name
            );
        }
    }

    #[test]
    fn a_preset_never_touches_the_operators_audio_folder_hotkeys_or_link() {
        let before = baseline();
        for preset in all() {
            let after = preset.applied(&before);
            assert_eq!(
                after.audio.mic_device, before.audio.mic_device,
                "{}",
                preset.name
            );
            assert_eq!(
                after.audio.mic_volume, before.audio.mic_volume,
                "{}",
                preset.name
            );
            assert_eq!(after.record.folder, before.record.folder, "{}", preset.name);
            assert_eq!(after.hotkeys, before.hotkeys, "{}", preset.name);
            assert_eq!(after.links, before.links, "{}", preset.name);
            assert_eq!(after.ui.theme, before.ui.theme, "{}", preset.name);
        }
    }

    #[test]
    fn applying_a_preset_twice_is_idempotent() {
        let before = baseline();
        for preset in all() {
            let once = preset.applied(&before);
            let twice = preset.applied(&once);
            assert_eq!(once, twice, "{} is not idempotent", preset.name);
        }
    }

    #[test]
    fn twisting_one_field_then_applying_is_one_row() {
        let before = baseline();
        for preset in all() {
            let applied = preset.applied(&before);
            let primary = preset
                .fields
                .iter()
                .find(|path| path.ends_with("bitrate_kbps"))
                .expect("every preset sets a bitrate");
            let mut twisted = applied.clone();
            let mut tree = serde_json::to_value(&twisted).unwrap();
            let segments: Vec<&str> = primary.split('.').collect();
            let mut node = &mut tree;
            for segment in &segments[..segments.len() - 1] {
                node = node.get_mut(*segment).unwrap();
            }
            node[segments[segments.len() - 1]] = serde_json::json!(1000);
            twisted = serde_json::from_value(tree).unwrap();

            let fixed = preset.applied(&twisted);
            let changes = diff(&Baseline::capture(&twisted), &fixed);
            assert_eq!(changes.len(), 1, "{}", preset.name);
            assert_eq!(changes[0].key_path, *primary, "{}", preset.name);
        }
    }

    #[test]
    fn summaries_match_the_numbers() {
        let before = baseline();
        let cases = [
            ("twitch_1080p60", 6000, "6,000 kbps"),
            ("twitch_936p60", 4500, "4,500 kbps"),
            ("youtube_1080p60", 9000, "9,000 kbps"),
            ("youtube_1440p60", 18_000, "18,000 kbps"),
            ("record_hq", 40_000, "40 Mbps"),
        ];
        for (id, bitrate, needle) in cases {
            let preset = find(id).unwrap();
            let after = preset.applied(&before);
            let actual = if preset.id == "record_hq" {
                after.record.encoder.bitrate_kbps
            } else {
                after.stream.encoder.bitrate_kbps
            };
            assert_eq!(actual, bitrate, "{id}");
            assert!(
                preset.summary.contains(needle),
                "{} summary {:?} is missing {needle}",
                preset.name,
                preset.summary
            );
        }
    }

    #[test]
    fn the_936p_preset_scales_down_from_a_1080p_canvas() {
        let after = find("twitch_936p60").unwrap().applied(&baseline());
        assert_eq!(
            (after.video.base_width, after.video.base_height),
            (1920, 1080)
        );
        assert_eq!(
            (after.video.output_width, after.video.output_height),
            (1664, 936)
        );
        assert_eq!(after.video.fps, 60);
        assert_eq!(after.stream.encoder.keyframe_interval_secs, 2);
    }

    #[test]
    fn hardware_demand_is_flagged_before_applying() {
        let mut software = baseline();
        software.stream.encoder.encoder = "libx264".into();
        let mut hardware = baseline();
        hardware.stream.encoder.encoder = "h264_nvenc".into();

        let preset = find("youtube_1440p60").unwrap();
        assert!(preset.warning(&software, Some(true)).is_some());
        assert!(preset.warning(&hardware, Some(false)).is_some());
        assert!(preset.warning(&hardware, None).is_some());
        assert!(preset.warning(&hardware, Some(true)).is_none());

        // The warning is the capability model's, so it names the evidence it came from.
        let software_warning = preset.warning(&software, Some(true)).unwrap();
        assert!(
            software_warning.contains("APP-ERIC.md"),
            "the model cites its rule: {software_warning}"
        );
        assert!(software_warning.contains("x264"), "{software_warning}");

        // The modest presets are not flagged even while the probe is pending.
        for id in [
            "twitch_1080p60",
            "twitch_936p60",
            "youtube_1080p60",
            "record_hq",
        ] {
            assert!(find(id).unwrap().warning(&hardware, None).is_none(), "{id}");
        }
    }

    /// The exact pending-panel rows for Twitch 1080p60 from the reference baseline (pasted into
    /// docs/SETTINGS-PRESETS.md).
    #[test]
    fn twitch_1080p60_reference_rows() {
        let mut before = baseline();
        before.stream.service = "YouTube (RTMPS)".into();
        before.stream.server = "rtmps://a.rtmps.youtube.com:443/live2".into();
        before.stream.encoder.bitrate_kbps = 4500;
        before.stream.encoder.keyframe_interval_secs = 10;
        let after = find("twitch_1080p60").unwrap().applied(&before);

        let changes = diff(&Baseline::capture(&before), &after);
        assert_eq!(
            crate::settings_diff::summary(&changes).to_string(),
            "8 changes · Stream (5) · Video (3)"
        );
        let rows: Vec<String> = changes
            .iter()
            .map(|change| {
                format!(
                    "{} · {} · {} → {}",
                    change.section.label(),
                    change.label,
                    change.before.text,
                    change.after.text
                )
            })
            .collect();
        assert_eq!(
            rows,
            vec![
                "Stream · Stream bitrate · 4,500 kbps → 6,000 kbps",
                "Stream · Stream keyframe interval · 10 s → 2 s",
                "Stream · Stream rate control · VBR → CBR",
                "Stream · Stream server · rtmps://a.rtmps.youtube.com:443/live2 → rtmp://live.twitch.tv/app",
                "Stream · Stream service · YouTube (RTMPS) → Twitch",
                "Video · Canvas resolution · 1280 × 720 (720p) → 1920 × 1080 (1080p)",
                "Video · Frame rate · 30 fps → 60 fps",
                "Video · Output resolution · 1280 × 720 (720p) → 1920 × 1080 (1080p)",
            ]
        );
    }
}
