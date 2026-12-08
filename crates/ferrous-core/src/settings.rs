use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum RateControl {
    /// Constant bitrate: what streaming services expect.
    Cbr,
    /// Variable bitrate with a peak cap.
    Vbr,
    /// Constant quality (CRF for x264/x265/SVT-AV1, CQ for NVENC, ICQ for QSV).
    Quality,
    /// Constant quantizer.
    Cqp,
}

impl RateControl {
    pub const ALL: [RateControl; 4] = [Self::Cbr, Self::Vbr, Self::Quality, Self::Cqp];
    pub fn label(self) -> &'static str {
        match self {
            Self::Cbr => "CBR",
            Self::Vbr => "VBR",
            Self::Quality => "Constant quality (CRF/CQ)",
            Self::Cqp => "CQP",
        }
    }
}

/// How much NVENC effort goes into quality at the same bitrate.
///
/// `Auto` keeps the target profile's choices (record: look-ahead, multipass and B-frame references
/// on; live/replay: off). `Balanced` turns all three off: a 1080p60 record measured about two
/// points less 3D with it at the same bitrate. `Quality` forces them on.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EncoderEffort {
    #[default]
    Auto,
    Quality,
    Balanced,
}

impl EncoderEffort {
    pub const ALL: [EncoderEffort; 3] = [Self::Auto, Self::Quality, Self::Balanced];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Quality => "quality",
            Self::Balanced => "balanced",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Auto => "Auto (follows the target)",
            Self::Quality => "Quality",
            Self::Balanced => "Balanced (less GPU)",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct EncoderSettings {
    /// FFmpeg encoder name, e.g. `h264_nvenc`, `libx264`, `av1_qsv`.
    pub encoder: String,
    pub rate_control: RateControl,
    pub bitrate_kbps: u32,
    /// CRF / CQ / QP value, depending on the rate control.
    pub quality: u32,
    /// Encoder-specific preset name. Empty = encoder default.
    pub preset: String,
    pub keyframe_interval_secs: u32,
    pub b_frames: u32,
    /// Extra raw FFmpeg arguments appended after the generated ones.
    #[serde(default)]
    pub custom_args: String,
    /// NVENC effort; `auto` (the default) follows the output's target profile. Ignored by
    /// encoders other than NVENC and by the FFmpeg path.
    #[serde(default)]
    pub effort: EncoderEffort,
}

impl Default for EncoderSettings {
    fn default() -> Self {
        Self::streaming_default()
    }
}

impl EncoderSettings {
    pub fn streaming_default() -> Self {
        Self {
            encoder: "libx264".into(),
            rate_control: RateControl::Cbr,
            bitrate_kbps: 6000,
            quality: 23,
            preset: "veryfast".into(),
            keyframe_interval_secs: 2,
            b_frames: 2,
            custom_args: String::new(),
            effort: EncoderEffort::Auto,
        }
    }

    pub fn recording_default() -> Self {
        Self {
            rate_control: RateControl::Quality,
            bitrate_kbps: 40000,
            quality: 20,
            keyframe_interval_secs: 2,
            ..Self::streaming_default()
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum AudioCodec {
    Aac,
    Opus,
    Flac,
    Pcm,
}

impl AudioCodec {
    pub const ALL: [AudioCodec; 4] = [Self::Aac, Self::Opus, Self::Flac, Self::Pcm];
    pub fn label(self) -> &'static str {
        match self {
            Self::Aac => "AAC",
            Self::Opus => "Opus",
            Self::Flac => "FLAC (lossless)",
            Self::Pcm => "PCM (uncompressed)",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum RecordingFormat {
    Mkv,
    Mp4,
    FragmentedMp4,
    Mov,
    MpegTs,
    Flv,
}

impl RecordingFormat {
    pub const ALL: [RecordingFormat; 6] = [
        Self::Mkv,
        Self::Mp4,
        Self::FragmentedMp4,
        Self::Mov,
        Self::MpegTs,
        Self::Flv,
    ];
    pub fn label(self) -> &'static str {
        match self {
            Self::Mkv => "Matroska (.mkv), crash-safe",
            Self::Mp4 => "MPEG-4 (.mp4)",
            Self::FragmentedMp4 => "Fragmented MP4 (.mp4), crash-safe",
            Self::Mov => "QuickTime (.mov)",
            Self::MpegTs => "MPEG-TS (.ts)",
            Self::Flv => "FLV (.flv)",
        }
    }
    pub fn extension(self) -> &'static str {
        match self {
            Self::Mkv => "mkv",
            Self::Mp4 | Self::FragmentedMp4 => "mp4",
            Self::Mov => "mov",
            Self::MpegTs => "ts",
            Self::Flv => "flv",
        }
    }
    pub fn ffmpeg_muxer(self) -> &'static str {
        match self {
            Self::Mkv => "matroska",
            Self::Mp4 | Self::FragmentedMp4 => "mp4",
            Self::Mov => "mov",
            Self::MpegTs => "mpegts",
            Self::Flv => "flv",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum RendererMode {
    /// GPU when an adapter is available, otherwise CPU.
    #[default]
    Auto,
    Cpu,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct VideoSettings {
    /// Canvas the scene is composed on.
    pub base_width: u32,
    pub base_height: u32,
    /// Scaled resolution sent to encoders.
    pub output_width: u32,
    pub output_height: u32,
    pub fps: u32,
    #[serde(default)]
    pub renderer: RendererMode,
    /// Second canvas for vertical platforms (TikTok, Shorts, Reels). `None` = off.
    #[serde(default)]
    pub vertical: Option<(u32, u32)>,
    /// Where the canvas is converted for FFmpeg encoders: always decided automatically (no longer a
    /// setting); tests force one side to compare them.
    #[serde(skip)]
    pub conversion: ConversionMode,
    /// Ask Windows to schedule Ferrous's GPU work ahead of other programs'
    /// (a game's), which cuts rendering lag when the game maxes the GPU.
    /// Works best when Ferrous runs as administrator. On by default, as in OBS.
    #[serde(default = "yes")]
    pub gpu_priority: bool,
    /// NVIDIA encoders run inside Ferrous, fed straight from the canvas on the GPU (as in OBS);
    /// FFmpeg only writes the file or sends the stream. Falls back by itself when unavailable.
    #[serde(default = "yes")]
    pub zero_copy_encoding: bool,
    /// The compositor draws on the window's own GPU device and the window shows the preview straight
    /// from it (as OBS does), with nothing copied to the CPU. On by default: the alternative is a
    /// full BGRA read-back plus texture upload per frame. Measured on the 4070 Ti SUPER, that path
    /// costs 19.3 % GPU idle vs 5.5 % with the shared device, and a moving pointer adds ~1.8 pp with
    /// the read-back and nothing without it. share_window_device falls back to the CPU path by
    /// itself when the device cannot be shared (not D3D12, driver refusal). Takes effect on restart.
    #[serde(default = "yes")]
    pub gpu_preview: bool,
    /// Ferrous Link pictures decoded by the GPU stay there: converted to colour and handed to the compositor
    /// without being copied to memory and back. Off until it has been proven on more machines.
    #[serde(default)]
    pub gpu_link_frames: bool,
}

fn yes() -> bool {
    true
}

/// Where the composed canvas becomes the encoder's input.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum ConversionMode {
    /// Ferrous when the frame rate would strain the pipe (above 1080p60) or
    /// there are cores to spare (8 or more), FFmpeg otherwise.
    #[default]
    Auto,
    /// In Ferrous, multi-threaded, before the pipe (1.5 bytes/pixel to FFmpeg).
    #[serde(alias = "Ember")]
    Ferrous,
    /// Inside FFmpeg (BGRA over the pipe, FFmpeg's Lanczos scaler).
    Ffmpeg,
}

impl Default for VideoSettings {
    fn default() -> Self {
        Self {
            base_width: 1920,
            base_height: 1080,
            output_width: 1920,
            output_height: 1080,
            fps: 60,
            renderer: RendererMode::Auto,
            vertical: None,
            conversion: ConversionMode::Auto,
            gpu_priority: true,
            zero_copy_encoding: true,
            gpu_preview: false,
            gpu_link_frames: false,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct StreamSettings {
    pub service: String,
    /// e.g. `rtmp://live.twitch.tv/app`, `srt://host:port`, or a WHIP URL.
    pub server: String,
    pub key: String,
    pub encoder: EncoderSettings,
    pub audio_bitrate_kbps: u32,
    /// Which mixer track (0-based) is streamed.
    #[serde(default)]
    pub audio_track: usize,
}

impl Default for StreamSettings {
    fn default() -> Self {
        Self {
            service: "Twitch".into(),
            server: "rtmp://live.twitch.tv/app".into(),
            key: String::new(),
            encoder: EncoderSettings::streaming_default(),
            audio_bitrate_kbps: 160,
            audio_track: 0,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct RecordSettings {
    pub folder: PathBuf,
    pub format: RecordingFormat,
    /// Reuse the streaming encoder settings instead of `encoder`.
    pub same_as_stream: bool,
    pub encoder: EncoderSettings,
    pub audio_codec: AudioCodec,
    pub audio_bitrate_kbps: u32,
    /// chrono format string for the file name.
    pub filename_format: String,
    /// Audio tracks written to the file (bit 0 = track 1). MKV/MOV/MP4 support several.
    #[serde(default = "track1")]
    pub audio_tracks: u32,
    /// Record at this size instead of the stream's output size (e.g. stream
    /// 1080p, record at the full canvas resolution). `None` = same as output.
    #[serde(default)]
    pub output_size: Option<(u32, u32)>,
    /// Join `… (recovered).mkv` segments into `… (joined).mkv` when a recording is stopped after a
    /// device failure (M3). Off leaves the segments as they are. Recordings only: a replay buffer is
    /// a ring and is never joined.
    #[serde(default = "default_true")]
    pub join_recovered_segments: bool,
    /// Also write a second file off the vertical canvas (suffixed `-vertical`, see
    /// `ferrous_engine`'s recording start), alongside the main recording. Mirrors
    /// `ReplaySettings::vertical_too`; needs `video.vertical` set (`validate.rs` warns otherwise).
    #[serde(default)]
    pub vertical_too: bool,
}

impl Default for RecordSettings {
    fn default() -> Self {
        Self {
            folder: crate::paths::default_recording_dir(),
            format: RecordingFormat::Mkv,
            same_as_stream: false,
            encoder: EncoderSettings::recording_default(),
            audio_codec: AudioCodec::Aac,
            audio_bitrate_kbps: 192,
            filename_format: "%Y-%m-%d %H-%M-%S".into(),
            audio_tracks: 1,
            output_size: None,
            join_recovered_segments: true,
            vertical_too: false,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AudioSettings {
    /// Output device to capture via WASAPI loopback. `None` = system default.
    pub desktop_device: Option<String>,
    pub desktop_enabled: bool,
    /// Input device (microphone). `None` = system default.
    pub mic_device: Option<String>,
    pub mic_enabled: bool,
    /// Linear gain, 0.0 to 2.0.
    pub desktop_volume: f32,
    pub mic_volume: f32,
    /// Names the person gave the two permanent mixer channels (empty = the built-in names).
    #[serde(default)]
    pub desktop_name: String,
    #[serde(default)]
    pub mic_name: String,
    #[serde(default)]
    pub desktop_muted: bool,
    #[serde(default)]
    pub mic_muted: bool,
    #[serde(default)]
    pub desktop_filters: crate::filters::AudioFilters,
    #[serde(default)]
    pub mic_filters: crate::filters::AudioFilters,
    #[serde(default = "track1")]
    pub desktop_tracks: u32,
    #[serde(default = "track1")]
    pub mic_tracks: u32,
    /// 0 off, 1 monitor only, 2 monitor and output.
    #[serde(default)]
    pub desktop_monitor: u8,
    #[serde(default)]
    pub mic_monitor: u8,
    /// Sync offsets in milliseconds (hold the channel back).
    #[serde(default)]
    pub desktop_delay_ms: u32,
    #[serde(default)]
    pub mic_delay_ms: u32,
    /// Output device for audio monitoring. `None` = system default.
    #[serde(default)]
    pub monitor_device: Option<String>,
    /// Extra mixer channels beyond the built-in Desktop Audio and Mic/Aux: each one is a named
    /// Windows audio device, read either as a WASAPI loopback (an output device such as a GoXLR
    /// playback channel) or as a normal input. Used for the GoXLR integration; anything else that
    /// wants extra channels later reuses the same list.
    #[serde(default)]
    pub extra_inputs: Vec<ExtraAudioInput>,
}

/// One extra mixer channel sourced from a named Windows audio device (see `AudioSettings::extra_inputs`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ExtraAudioInput {
    /// Stable id (the mixer channel id); not shown to the user.
    pub id: String,
    pub name: String,
    /// The device's label, matched the same way `desktop_device`/`mic_device` are.
    pub device: String,
    /// `true`: an output device, read via WASAPI loopback (a playback channel). `false`: a normal
    /// input (recording) device.
    pub loopback: bool,
    pub enabled: bool,
    pub volume: f32,
    pub muted: bool,
    #[serde(default = "track1")]
    pub tracks: u32,
    /// 0 off, 1 monitor only, 2 monitor and output.
    #[serde(default)]
    pub monitor: u8,
    #[serde(default)]
    pub delay_ms: u32,
    #[serde(default)]
    pub filters: crate::filters::AudioFilters,
    /// Channels sharing a group name collapse into one row in the mixer (meter and mute only);
    /// `None` is never grouped.
    #[serde(default)]
    pub group: Option<String>,
}

impl Default for ExtraAudioInput {
    fn default() -> Self {
        Self {
            id: String::new(),
            name: String::new(),
            device: String::new(),
            loopback: true,
            enabled: true,
            volume: 1.0,
            muted: false,
            tracks: 1,
            monitor: 0,
            delay_ms: 0,
            filters: Default::default(),
            group: None,
        }
    }
}

fn track1() -> u32 {
    1
}

fn default_true() -> bool {
    true
}

fn default_replay_secs() -> u32 {
    30
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ReplaySettings {
    /// How much history to keep.
    #[serde(default = "default_replay_secs")]
    pub seconds: u32,
    /// Saved clip container.
    pub format: RecordingFormat,
    /// Also keep a vertical-canvas buffer and save a ready-to-post vertical clip.
    #[serde(default)]
    pub vertical_too: bool,
}

impl Default for ReplaySettings {
    fn default() -> Self {
        Self {
            seconds: 30,
            format: RecordingFormat::Mp4,
            vertical_too: false,
        }
    }
}

impl Default for AudioSettings {
    fn default() -> Self {
        Self {
            desktop_device: None,
            desktop_enabled: true,
            mic_device: None,
            mic_enabled: true,
            desktop_volume: 1.0,
            mic_volume: 1.0,
            desktop_name: String::new(),
            mic_name: String::new(),
            desktop_muted: false,
            mic_muted: false,
            desktop_filters: Vec::new(),
            mic_filters: Vec::new(),
            desktop_tracks: 1,
            mic_tracks: 1,
            desktop_monitor: 0,
            mic_monitor: 0,
            desktop_delay_ms: 0,
            mic_delay_ms: 0,
            monitor_device: None,
            extra_inputs: Vec::new(),
        }
    }
}

/// What a global hotkey does.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum HotkeyAction {
    ToggleRecording,
    ToggleStreaming,
    ToggleReplayBuffer,
    SaveReplay,
    /// Switch the program scene (or the preview scene in studio mode).
    SwitchScene {
        scene: String,
    },
    /// Studio mode: send preview to program.
    Transition,
    ToggleSourceVisibility {
        scene: String,
        source: String,
    },
    /// Mixer channel name, e.g. "Mic/Aux".
    ToggleMute {
        channel: String,
    },
    /// Plays one Soundboard pad (by id). Bound from the pad itself, in the Soundboard dock, not
    /// from the general hotkeys list, so it carries no entry in `all()`.
    PlaySound {
        pad: String,
    },
    /// Stops every Soundboard pad that is currently playing.
    StopAllSounds,
}

impl HotkeyAction {
    pub fn label(&self) -> &'static str {
        match self {
            Self::ToggleRecording => "Start/Stop Recording",
            Self::ToggleStreaming => "Start/Stop Streaming",
            Self::ToggleReplayBuffer => "Start/Stop Replay Buffer",
            Self::SaveReplay => "Save Replay",
            Self::SwitchScene { .. } => "Switch to Scene",
            Self::Transition => "Studio Mode Transition",
            Self::ToggleSourceVisibility { .. } => "Show/Hide Source",
            Self::ToggleMute { .. } => "Mute/Unmute",
            Self::PlaySound { .. } => "Play Soundboard Pad",
            Self::StopAllSounds => "Stop All Sounds",
        }
    }

    pub fn all() -> Vec<HotkeyAction> {
        vec![
            Self::ToggleRecording,
            Self::ToggleStreaming,
            Self::ToggleReplayBuffer,
            Self::SaveReplay,
            Self::SwitchScene {
                scene: String::new(),
            },
            Self::Transition,
            Self::ToggleSourceVisibility {
                scene: String::new(),
                source: String::new(),
            },
            Self::ToggleMute {
                channel: "Mic/Aux".into(),
            },
            Self::StopAllSounds,
        ]
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Hotkey {
    /// e.g. "Ctrl+Shift+R", "F9".
    pub keys: String,
    #[serde(flatten)]
    pub action: HotkeyAction,
}

/// A named set of recording settings: encoder, container, audio and
/// recording size. Applied to [`RecordSettings`] in one click.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RecordingPreset {
    pub name: String,
    pub encoder: EncoderSettings,
    pub format: RecordingFormat,
    pub audio_codec: AudioCodec,
    pub audio_bitrate_kbps: u32,
    #[serde(default)]
    pub output_size: Option<(u32, u32)>,
}

impl RecordingPreset {
    /// Snapshot of the current recording settings under `name`.
    pub fn from_record(
        name: impl Into<String>,
        r: &RecordSettings,
        fallback_encoder: &EncoderSettings,
    ) -> Self {
        let encoder = if r.same_as_stream {
            fallback_encoder.clone()
        } else {
            r.encoder.clone()
        };
        Self {
            name: name.into(),
            encoder,
            format: r.format,
            audio_codec: r.audio_codec,
            audio_bitrate_kbps: r.audio_bitrate_kbps,
            output_size: r.output_size,
        }
    }

    /// Writes this preset into `r` (folder, file name and tracks are kept).
    pub fn apply_to(&self, r: &mut RecordSettings) {
        r.same_as_stream = false;
        r.encoder = self.encoder.clone();
        r.format = self.format;
        r.audio_codec = self.audio_codec;
        r.audio_bitrate_kbps = self.audio_bitrate_kbps;
        r.output_size = self.output_size;
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub video: VideoSettings,
    pub stream: StreamSettings,
    pub record: RecordSettings,
    pub audio: AudioSettings,
    /// Explicit path to ffmpeg.exe. Empty = next to the app, then PATH.
    #[serde(default)]
    pub ffmpeg_path: String,
    #[serde(default)]
    pub replay: ReplaySettings,
    #[serde(default)]
    pub hotkeys: Vec<Hotkey>,
    #[serde(default)]
    pub remote: RemoteSettings,
    /// Extra stream destinations (multistreaming, vertical platforms).
    #[serde(default)]
    pub destinations: Vec<StreamDestination>,
    /// Ferrous Link outputs (send video/audio to other Ferrous instances).
    #[serde(default)]
    pub links: Vec<LinkOutputSettings>,
    /// Where Ferrous's background work (Ferrous Link encoders and other helpers) runs.
    #[serde(default)]
    pub cpu_mode: crate::cpu::CpuMode,
    #[serde(default)]
    pub ui: UiSettings,
    /// User-saved recording presets (the built-in ones are generated).
    #[serde(default)]
    pub recording_presets: Vec<RecordingPreset>,
    #[serde(default)]
    pub soundboard: SoundboardSettings,
}

/// How a pad behaves on repeated presses (ignored by `Hold`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Retrigger {
    /// Pressing it again starts over from the beginning.
    Restart,
    /// Pressing it again starts a second, overlapping playback.
    Overlap,
    /// Pressing it again stops it if it's already playing.
    StopIfPlaying,
}

/// When a pad plays and stops.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum PlayMode {
    OneShot,
    Loop,
    /// Plays only while the hotkey is held down.
    Hold,
}

/// One Soundboard pad: a sound clip, how it plays, and the hotkey that triggers it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SoundPad {
    /// Stable id (also the mixer channel's voice id internally); not shown to the user.
    pub id: String,
    pub name: String,
    /// Absolute path to the sound file.
    pub file: String,
    /// e.g. "Ctrl+Shift+1". Empty = no hotkey; registered alongside the general hotkeys.
    pub hotkey: String,
    pub mode: PlayMode,
    pub retrigger: Retrigger,
    /// Linear gain for this pad, 0.0 to 2.0, on top of the Soundboard channel's own fader.
    pub volume: f32,
    /// A colour for the pad button, as a hex string ("#rrggbb"); empty = the theme's default.
    #[serde(default)]
    pub color: String,
}

impl Default for SoundPad {
    fn default() -> Self {
        Self {
            id: String::new(),
            name: "New sound".into(),
            file: String::new(),
            hotkey: String::new(),
            mode: PlayMode::OneShot,
            retrigger: Retrigger::Restart,
            volume: 1.0,
            color: String::new(),
        }
    }
}

/// The Soundboard: a grid of pads that play through their own mixer channel.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SoundboardSettings {
    pub pads: Vec<SoundPad>,
    /// Turn down other channels while any pad plays (a mic especially); 0 = off.
    pub duck_db: f32,
    /// Channel ids ducked while a pad plays (e.g. "mic"). Empty with `duck_db` > 0 ducks nothing.
    pub duck_channels: Vec<String>,
    /// The built-in starter sounds have been added once; never re-added, so deleting them sticks.
    pub starters_added: bool,
}

impl Default for SoundboardSettings {
    fn default() -> Self {
        Self {
            pads: Vec::new(),
            duck_db: 0.0,
            duck_channels: vec!["mic".into()],
            starters_added: false,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum DockState {
    Docked,
    Floating,
    Hidden,
}

/// Maps a saved interface-style id to one of the three current styles.
///
/// The old glass/animated themes are the ancestors of Studio Glass, so they migrate there; the
/// neutral themes become Graphite and the black/red console themes become Broadcast. An unknown id
/// falls back to Studio Glass, the same as the runtime palette lookup. Returns the new id and whether
/// it had to change.
pub fn migrate_theme_id(id: &str) -> (&'static str, bool) {
    let id = id.trim().to_ascii_lowercase();
    match id.as_str() {
        "graphite" | "ember" | "ferrous" | "" => ("graphite", id != "graphite"),
        "glass" => ("glass", false),
        "broadcast" | "amoled" | "bloodmoon" => ("broadcast", id != "broadcast"),
        // 1.1.4's glass/backdrop themes: Studio Glass is their successor.
        "thunderhead" | "vapor" | "synthwave" | "aurora" | "nebula" | "sakura" | "rainfall"
        | "neon_noir" | "neon noir" | "neon-noir" => ("glass", true),
        _ => ("glass", true),
    }
}

/// Which docks are shown and how, plus stats-dock preferences.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct UiSettings {
    /// Dock id -> state. Missing ids use their default.
    pub docks: std::collections::BTreeMap<String, DockState>,
    /// Stats the user turned off in the Stats dock.
    pub hidden_stats: Vec<String>,
    /// Source types added most recently (newest first), for the Add Source window.
    pub recent_sources: Vec<String>,
    /// Performance Monitor: only list sources in the current scene.
    pub perf_current_scene_only: bool,
    /// The first-run setup (benchmark) has been completed or skipped.
    pub setup_done: bool,
    /// The current dock layout (serialized dock tree; owned by the UI).
    pub layout: Option<String>,
    /// Layouts the user saved by name.
    pub saved_layouts: std::collections::BTreeMap<String, String>,
    /// Docks can't be dragged, closed or resized by accident.
    pub lock_layout: bool,
    /// Audio Mixer in OBS's vertical layout (strips side by side).
    pub mixer_vertical: bool,
    /// User-defined docks that show a web page (chat, alerts, activity feeds).
    pub custom_docks: Vec<CustomDock>,
    /// Show the live preview. Off saves the CPU/GPU spent drawing it;
    /// streaming and recording are unaffected.
    pub preview_enabled: bool,
    /// Preview frame-rate cap; 0 = the canvas frame rate.
    pub preview_max_fps: u32,
    /// Vertical preview detail: 0 = as sharp as the dock shows it, 1 = half the width, 2 = quarter. Lower is
    /// cheaper to draw; the stream and recordings are unaffected.
    #[serde(default)]
    pub vertical_preview_detail: u8,
    /// Draw the preview at no more than 30 fps while another window (a game) is in front of Ferrous.
    /// Nobody watches a covered window at full rate, and on a single PC the preview's GPU and CPU
    /// time comes straight out of the game's.
    #[serde(default = "yes")]
    pub preview_slow_when_inactive: bool,
    /// One-time layout updates already applied to `layout` (1: the
    /// Properties dock closed when properties moved to the right-click menu).
    pub layout_rev: u32,
    /// Interface style id (`graphite`, `glass` or `broadcast`). Old ids are mapped to one of these
    /// on load and written back, so a stale `thunderhead` can never linger in a profile.
    pub theme: String,
    /// Glass panels on Studio Glass: 0 solid, 1 light, 2 full.
    pub glass: u8,
    /// Animations: 0 off, 1 reduced, 2 full. Backdrops no longer animate.
    pub motion: u8,
    /// Simple layout: only scenes, sources, preview, mixer and the big
    /// record / stream buttons. Off = every dock and menu.
    pub simple_mode: bool,
    /// The Advanced layout, parked here while Simple mode is on.
    pub advanced_layout: Option<String>,
    /// Interface zoom, 0.8 to 2.0.
    pub ui_scale: f32,
    /// Black background, white text, strong outlines.
    pub high_contrast: bool,
    /// Meters add hatching and a colour-blind-safe palette to the colours.
    pub meter_patterns: bool,
    /// Old "Reduce motion" switch, now part of `motion` (Off): read once from older settings.
    #[serde(default, skip_serializing)]
    pub reduce_motion: bool,
    /// The first-run tour has been finished or skipped.
    pub tour_done: bool,
    /// Check for common problems when Start Recording / Start Streaming is clicked.
    pub preflight: bool,
    /// The most times a second the Ferrous window redraws itself; 0 = no limit. Doesn't change the
    /// video's frame rate, only how often the interface (and its preview) is drawn.
    pub max_fps: u32,
    /// Mixer channel groups the user collapsed into one row (meter and mute only); e.g. "GoXLR".
    #[serde(default)]
    pub mixer_collapsed_groups: Vec<String>,
    /// Ask GitHub for the latest release once at startup.
    #[serde(default = "default_check_updates")]
    pub check_updates: bool,
}

fn default_check_updates() -> bool {
    true
}

/// A custom browser dock: a named dock showing a web page, like OBS's
/// "Custom Browser Docks". `id` is stable, so the layout keeps its place
/// when the dock is renamed or its URL changes.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CustomDock {
    pub id: u32,
    pub name: String,
    pub url: String,
}

impl Default for UiSettings {
    fn default() -> Self {
        Self {
            docks: Default::default(),
            hidden_stats: Vec::new(),
            recent_sources: Vec::new(),
            perf_current_scene_only: false,
            setup_done: false,
            layout: None,
            saved_layouts: Default::default(),
            lock_layout: false,
            mixer_vertical: true,
            custom_docks: Vec::new(),
            preview_enabled: true,
            preview_max_fps: 30,
            vertical_preview_detail: 0,
            preview_slow_when_inactive: true,
            layout_rev: 0,
            theme: "graphite".into(),
            glass: 2,
            motion: 0,
            simple_mode: true,
            advanced_layout: None,
            ui_scale: 1.0,
            high_contrast: false,
            meter_patterns: false,
            reduce_motion: false,
            tour_done: false,
            preflight: true,
            max_fps: 60,
            mixer_collapsed_groups: Vec::new(),
            check_updates: true,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "codec", rename_all = "snake_case")]
pub enum LinkCodec {
    /// Parallel JPEG: lowest latency, moderate bandwidth. `full_chroma` keeps colour at full resolution
    /// (4:4:4: sharper coloured text and HUD edges, about twice the encode work); off sends 4:2:0 like obs-teleport.
    Jpeg {
        quality: u8,
        #[serde(default)]
        full_chroma: bool,
    },
    /// Exact pixels including alpha (LZ4 + frame deltas): best for overlays.
    Lossless,
    /// FFmpeg encoder (e.g. h264_nvenc): lowest bandwidth, a little more latency.
    Hardware {
        encoder: String,
        bitrate_kbps: u32,
        /// NVENC preset 1 (fastest) to 7 (best quality); other encoders ignore it.
        #[serde(default = "default_link_preset")]
        preset: u8,
    },
}

fn default_link_preset() -> u8 {
    6
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum LinkSourceTarget {
    Program,
    Scene { name: String },
    Source { name: String },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct LinkOutputSettings {
    pub enabled: bool,
    /// Shown to receivers.
    pub name: String,
    pub target: LinkSourceTarget,
    pub codec: LinkCodec,
    /// 0 = canvas size.
    pub width: u32,
    pub height: u32,
    /// 0 = canvas frame rate.
    pub fps: u32,
    /// 0 = default (47778, or the next free port).
    pub port: u16,
    /// Empty = open link; otherwise receivers need this PIN and traffic is encrypted.
    pub pin: String,
    pub audio: bool,
    /// Mixer track (0-based) sent with the video.
    pub audio_track: usize,
}

impl Default for LinkOutputSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            name: "Ferrous Link".into(),
            target: LinkSourceTarget::Program,
            codec: LinkCodec::Jpeg {
                quality: 92,
                full_chroma: false,
            },
            width: 0,
            height: 0,
            fps: 0,
            port: 0,
            pin: String::new(),
            audio: true,
            audio_track: 0,
        }
    }
}

/// The obs-websocket-compatible remote control server.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct RemoteSettings {
    pub enabled: bool,
    pub port: u16,
    /// Empty = no authentication (only allowed while the server listens on this PC alone).
    pub password: String,
    /// Let other PCs on the network connect. Off = this PC only. Needs a password.
    pub allow_network: bool,
}

impl Default for RemoteSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            port: 4455,
            password: String::new(),
            allow_network: false,
        }
    }
}

impl Settings {
    /// Loads settings, falling back to defaults (and logging) on any error so
    /// a corrupt file never prevents the app from starting.
    pub fn load_or_default(path: &Path) -> Self {
        let mut s = match std::fs::read_to_string(path) {
            Ok(text) => serde_json::from_str(&text).unwrap_or_else(|e| {
                // The last good save, if there is one, beats starting from scratch.
                if let Some(old) = std::fs::read_to_string(path.with_extension("json.bak"))
                    .ok()
                    .and_then(|t| serde_json::from_str::<Self>(&t).ok())
                {
                    let _ = std::fs::copy(path, path.with_extension("json.bad"));
                    log::warn!("settings file is invalid ({e}); restored the previous save");
                    return old;
                }
                // Keep the damaged file instead of silently overwriting it
                // with defaults the next time settings are saved.
                let bad = path.with_extension("json.bad");
                let kept = std::fs::copy(path, &bad).is_ok();
                log::warn!(
                    "settings file is invalid ({e}); using defaults{}",
                    if kept {
                        format!(", the old file is kept as {}", bad.display())
                    } else {
                        String::new()
                    }
                );
                Self::default()
            }),
            Err(_) => Self::default(),
        };
        s.sanitize();
        s
    }

    /// Puts hand-edited or damaged values back into a range the rest of the
    /// program can work with (a frame rate of 0 or a NaN zoom would otherwise
    /// crash something far from where the bad value came from).
    pub fn sanitize(&mut self) {
        let v = &mut self.video;
        v.fps = v.fps.clamp(1, 240);
        let even = |x: u32| (x.clamp(16, 16384)) & !1;
        v.base_width = even(v.base_width);
        v.base_height = even(v.base_height);
        v.output_width = even(v.output_width);
        v.output_height = even(v.output_height);
        v.vertical = v.vertical.map(|(w, h)| (even(w), even(h)));
        let u = &mut self.ui;
        u.ui_scale = if u.ui_scale.is_finite() {
            u.ui_scale.clamp(0.8, 2.0)
        } else {
            1.0
        };
        // Rewrite a pre-1.1.5 theme id to a current style now, so it never survives another save.
        // An old glass theme that had glass effects off (0) becomes Full: migrating it to a solid
        // Studio Glass would look like the style simply did not apply.
        let (theme, migrated) = migrate_theme_id(&u.theme);
        if u.theme != theme {
            u.theme = theme.to_string();
            if migrated && theme == "glass" && u.glass == 0 {
                u.glass = 2;
            }
        }
        u.glass = u.glass.min(2);
        u.motion = u.motion.min(2);
        // "Reduce motion" was its own switch; it is now Animations: Off.
        if std::mem::take(&mut u.reduce_motion) {
            u.motion = 0;
        }
        u.max_fps = if u.max_fps == 0 {
            0
        } else {
            u.max_fps.clamp(15, 480)
        };
        for e in [&mut self.stream.encoder, &mut self.record.encoder] {
            e.bitrate_kbps = e.bitrate_kbps.clamp(100, 500_000);
            e.keyframe_interval_secs = e.keyframe_interval_secs.clamp(1, 20);
            e.b_frames = e.b_frames.min(8);
        }
    }

    pub fn save(&self, path: &Path) -> anyhow::Result<()> {
        crate::paths::write_atomic(path, serde_json::to_string_pretty(self)?, Some("json.bak"))?;
        Ok(())
    }

    /// Encoder settings that recording will actually use.
    pub fn effective_record_encoder(&self) -> &EncoderSettings {
        if self.record.same_as_stream {
            &self.stream.encoder
        } else {
            &self.record.encoder
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Canvas {
    #[default]
    Main,
    Vertical,
}

/// An additional stream destination (multistreaming). Each has its own
/// canvas, encoder and bitrate and starts together with the main stream.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct StreamDestination {
    pub enabled: bool,
    pub name: String,
    pub server: String,
    pub key: String,
    /// Ask for server/key every time (platforms that issue per-session keys,
    /// such as TikTok LIVE). Nothing is saved when set.
    pub ask_each_time: bool,
    pub canvas: Canvas,
    /// 0 = canvas size.
    pub output_width: u32,
    pub output_height: u32,
    pub encoder: EncoderSettings,
    pub audio_bitrate_kbps: u32,
    pub audio_track: usize,
}

impl Default for StreamDestination {
    fn default() -> Self {
        Self {
            enabled: true,
            name: "Destination".into(),
            server: String::new(),
            key: String::new(),
            ask_each_time: false,
            canvas: Canvas::Main,
            output_width: 0,
            output_height: 0,
            encoder: EncoderSettings::streaming_default(),
            audio_bitrate_kbps: 160,
            audio_track: 0,
        }
    }
}

impl StreamDestination {
    /// TikTok LIVE preset: vertical canvas, per-session key, tuned H.264.
    /// TikTok issues a new server URL and key for each LIVE session; you
    /// paste them when you go live.
    pub fn tiktok(encoder: &str) -> Self {
        Self {
            name: "TikTok LIVE".into(),
            ask_each_time: true,
            canvas: Canvas::Vertical,
            output_width: 1080,
            output_height: 1920,
            encoder: EncoderSettings {
                encoder: encoder.to_string(),
                rate_control: RateControl::Cbr,
                bitrate_kbps: 6000,
                keyframe_interval_secs: 2,
                b_frames: 0,
                preset: String::new(),
                ..EncoderSettings::streaming_default()
            },
            audio_bitrate_kbps: 128,
            ..Self::default()
        }
    }
}

/// Common streaming destinations, pre-filled in the settings dialog.
pub const STREAM_SERVICES: &[(&str, &str)] = &[
    ("Twitch", "rtmp://live.twitch.tv/app"),
    ("YouTube (RTMPS)", "rtmps://a.rtmps.youtube.com:443/live2"),
    ("YouTube (RTMP)", "rtmp://a.rtmp.youtube.com/live2"),
    ("Facebook Live", "rtmps://live-api-s.facebook.com:443/rtmp"),
    // TikTok issues a server URL per LIVE session; paste it when going live.
    ("TikTok LIVE", ""),
    ("Custom", ""),
];

#[cfg(test)]
mod tests {
    use super::*;

    /// Old or hand-edited files with missing fields keep everything they do set.
    #[test]
    fn partial_settings_merge_with_defaults() {
        let s: Settings =
            serde_json::from_str(r#"{"remote":{"enabled":true,"port":4460},"video":{"fps":30}}"#)
                .unwrap();
        assert!(s.remote.enabled);
        assert_eq!(s.remote.port, 4460);
        assert_eq!(s.video.fps, 30);
        assert_eq!(s.video.base_width, 1920);
        assert_eq!(s.stream.encoder.encoder, "libx264");
        // Profiles written before the setting existed keep the X3D-aware default.
        assert_eq!(s.cpu_mode, crate::cpu::CpuMode::Auto);
    }

    /// Joining recovered recording segments is on, including for profiles from before the key.
    #[test]
    fn joining_recovered_segments_defaults_on_and_is_settable() {
        let s: Settings = serde_json::from_str(r#"{"record":{}}"#).unwrap();
        assert!(s.record.join_recovered_segments);
        let s: Settings =
            serde_json::from_str(r#"{"record":{"join_recovered_segments":false}}"#).unwrap();
        assert!(!s.record.join_recovered_segments);
    }

    #[test]
    fn record_vertical_too_defaults_off_and_is_settable() {
        // Same shape as ReplaySettings::vertical_too: absent -> false, and a saved settings file
        // from before this field existed still loads (an old recording doesn't gain a vertical
        // file it never asked for).
        let s: Settings = serde_json::from_str(r#"{"record":{}}"#).unwrap();
        assert!(!s.record.vertical_too);
        let s: Settings = serde_json::from_str(r#"{"record":{"vertical_too":true}}"#).unwrap();
        assert!(s.record.vertical_too);
    }

    #[test]
    fn old_theme_ids_are_migrated_and_not_persisted() {
        let mut s: Settings =
            serde_json::from_str(r#"{"ui":{"theme":"thunderhead","glass":0}}"#).unwrap();
        s.sanitize();
        assert_eq!(s.ui.theme, "glass");
        // Thunderhead was a glass theme; solid would hide the style's whole point.
        assert_eq!(s.ui.glass, 2);

        let mut s: Settings = serde_json::from_str(r#"{"ui":{"theme":"amoled"}}"#).unwrap();
        s.sanitize();
        assert_eq!(s.ui.theme, "broadcast");

        let mut s: Settings = serde_json::from_str(r#"{"ui":{"theme":"ember"}}"#).unwrap();
        s.sanitize();
        assert_eq!(s.ui.theme, "graphite");

        // A deliberate Solid Studio Glass choice is kept.
        let mut s: Settings =
            serde_json::from_str(r#"{"ui":{"theme":"glass","glass":0}}"#).unwrap();
        s.sanitize();
        assert_eq!(s.ui.theme, "glass");
        assert_eq!(s.ui.glass, 0);
    }

    #[test]
    fn unknown_theme_falls_back_to_glass_and_solid_becomes_full() {
        // Any id the palette lookup does not know migrates to Studio Glass; an old glass theme
        // that had the effects off (0) becomes Full so the style is visible at all.
        let mut s: Settings =
            serde_json::from_str(r#"{"ui":{"theme":"not-a-theme","glass":0}}"#).unwrap();
        s.sanitize();
        assert_eq!(s.ui.theme, "glass");
        assert_eq!(s.ui.glass, 2);

        // Only Solid is bumped; an explicit 1 (Light) survives the migration.
        let mut s: Settings =
            serde_json::from_str(r#"{"ui":{"theme":"mystery","glass":1}}"#).unwrap();
        s.sanitize();
        assert_eq!(s.ui.theme, "glass");
        assert_eq!(s.ui.glass, 1);
    }

    #[test]
    fn cpu_mode_reads_from_the_settings_field() {
        use crate::cpu::CpuMode;

        let s: Settings = serde_json::from_str(r#"{"cpu_mode":"always"}"#).unwrap();
        assert_eq!(s.cpu_mode, CpuMode::Always);

        let s: Settings = serde_json::from_str(r#"{"cpu_mode":"off"}"#).unwrap();
        assert_eq!(s.cpu_mode, CpuMode::Off);

        let s: Settings = serde_json::from_str(r#"{"cpu_mode":"auto"}"#).unwrap();
        assert_eq!(s.cpu_mode, CpuMode::Auto);

        // Missing field: profiles written before the setting existed keep the X3D-aware default.
        let s: Settings = serde_json::from_str(r#"{"video":{"fps":30}}"#).unwrap();
        assert_eq!(s.cpu_mode, CpuMode::Auto);
    }

    #[test]
    fn deprecated_link_cpu_key_is_ignored() {
        use crate::cpu::CpuMode;

        // Settings does not use `deny_unknown_fields`, so the retired `link_cpu` key is skipped
        // and `cpu_mode` takes its default rather than failing the whole profile.
        let s: Settings = serde_json::from_str(r#"{"link_cpu":true}"#).unwrap();
        assert_eq!(s.cpu_mode, CpuMode::Auto);
    }

    #[test]
    fn sanitize_keeps_a_valid_cpu_mode() {
        use crate::cpu::CpuMode;

        for mode in [CpuMode::Auto, CpuMode::Always, CpuMode::Off] {
            let mut s = Settings {
                cpu_mode: mode,
                ..Settings::default()
            };
            s.sanitize();
            assert_eq!(s.cpu_mode, mode);
        }
    }
}

#[cfg(test)]
mod sanitize_tests {
    use super::*;

    #[test]
    fn damaged_values_are_pulled_back_into_range() {
        let mut s = Settings::default();
        s.video.fps = 0;
        s.video.base_width = 0;
        s.video.output_height = 1_000_001;
        s.video.vertical = Some((1, 99_999));
        s.ui.ui_scale = f32::NAN;
        s.ui.glass = 9;
        s.stream.encoder.bitrate_kbps = 0;
        s.stream.encoder.keyframe_interval_secs = 0;
        s.sanitize();
        assert_eq!(s.video.fps, 1);
        assert!(s.video.base_width >= 16 && s.video.base_width % 2 == 0);
        assert_eq!(s.video.output_height, 16384);
        assert_eq!(s.video.vertical, Some((16, 16384)));
        assert_eq!(s.ui.ui_scale, 1.0);
        assert_eq!(s.ui.glass, 2);
        assert_eq!(s.stream.encoder.bitrate_kbps, 100);
        assert_eq!(s.stream.encoder.keyframe_interval_secs, 1);
    }

    #[test]
    fn defaults_are_already_sane() {
        let mut s = Settings::default();
        let before = serde_json::to_string(&s).unwrap();
        s.sanitize();
        assert_eq!(before, serde_json::to_string(&s).unwrap());
    }

    #[test]
    fn a_broken_file_is_kept_aside_not_lost() {
        let dir = std::env::temp_dir().join("ferrous-bad-settings-test");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("p.json");
        std::fs::write(&f, "{ \"video\": { \"fps\": \"sixty\" } }").unwrap();
        let s = Settings::load_or_default(&f);
        assert_eq!(s.video.fps, Settings::default().video.fps);
        assert!(dir.join("p.json.bad").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
