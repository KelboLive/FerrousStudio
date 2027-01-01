//! Settings: what the user can change, how it's stored, and how changes are detected.
//!
//! This file defines the settings schema (what fields exist), serialization
//! (how they're saved to disk), and change detection (what changed between
//! two settings snapshots). Agents working on settings UI or settings
//! persistence should read this first.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// How an encoder decides bitrate vs quality.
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
    /// Every rate-control mode, in UI order.
    pub const ALL: [RateControl; 4] = [Self::Cbr, Self::Vbr, Self::Quality, Self::Cqp];
    /// A short display name for the rate control, for the UI.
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
    /// Every encoder-effort level, in UI order.
    pub const ALL: [EncoderEffort; 3] = [Self::Auto, Self::Quality, Self::Balanced];

    /// The lowercase name used in the settings file.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Quality => "quality",
            Self::Balanced => "balanced",
        }
    }

    /// A display name for the effort level, for the UI.
    pub fn label(self) -> &'static str {
        match self {
            Self::Auto => "Auto (follows the target)",
            Self::Quality => "Quality",
            Self::Balanced => "Balanced (less GPU)",
        }
    }
}

/// Encoder choice and rate-control settings for one output.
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
    /// The defaults for a live stream: CBR at 6 Mbps, x264 veryfast.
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

    /// The defaults for a recording: constant quality at 40 Mbps, on top of the streaming defaults.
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

/// One encoder family's presets: the FFmpeg names that share them, the names they accept, and the
/// one a new profile gets. Mirrors `ferrous_encode::catalog` (which cannot be used from here: the
/// catalog depends on this crate, not the other way round); `app/src/settings_ui.rs` has a parity
/// test that fails the build if the two ever disagree.
pub struct PresetFamily {
    pub encoders: &'static [&'static str],
    pub presets: &'static [&'static str],
    pub default: &'static str,
}

const X26X_PRESETS: &[&str] = &[
    "ultrafast",
    "superfast",
    "veryfast",
    "faster",
    "fast",
    "medium",
    "slow",
    "slower",
    "veryslow",
];
const NVENC_PRESETS: &[&str] = &["p1", "p2", "p3", "p4", "p5", "p6", "p7"];
const QSV_PRESETS: &[&str] = &[
    "veryfast", "faster", "fast", "medium", "slow", "slower", "veryslow",
];
const AMF_PRESETS: &[&str] = &["speed", "balanced", "quality"];
const AMF_AV1_PRESETS: &[&str] = &["speed", "balanced", "quality", "high_quality"];
const SVT_PRESETS: &[&str] = &[
    "0", "1", "2", "3", "4", "5", "6", "7", "8", "9", "10", "11", "12", "13",
];
const AOM_PRESETS: &[&str] = &["0", "1", "2", "3", "4", "5", "6", "7", "8"];
const NO_PRESETS: &[&str] = &[];

/// Every encoder `ferrous_encode::catalog` knows, with its presets and default.
pub const PRESET_FAMILIES: &[PresetFamily] = &[
    PresetFamily {
        encoders: &["h264_nvenc", "hevc_nvenc", "av1_nvenc"],
        presets: NVENC_PRESETS,
        default: "p5",
    },
    PresetFamily {
        encoders: &["h264_amf", "hevc_amf"],
        presets: AMF_PRESETS,
        default: "quality",
    },
    PresetFamily {
        encoders: &["av1_amf"],
        presets: AMF_AV1_PRESETS,
        default: "quality",
    },
    PresetFamily {
        encoders: &["h264_qsv", "hevc_qsv", "av1_qsv"],
        presets: QSV_PRESETS,
        default: "medium",
    },
    PresetFamily {
        encoders: &[
            "h264_d3d12va",
            "hevc_d3d12va",
            "av1_d3d12va",
            "h264_vulkan",
            "hevc_vulkan",
            "av1_vulkan",
            "h264_mf",
            "hevc_mf",
        ],
        presets: NO_PRESETS,
        default: "",
    },
    PresetFamily {
        encoders: &["libx264"],
        presets: X26X_PRESETS,
        default: "veryfast",
    },
    PresetFamily {
        encoders: &["libx265"],
        presets: X26X_PRESETS,
        default: "fast",
    },
    PresetFamily {
        encoders: &["libsvtav1"],
        presets: SVT_PRESETS,
        default: "8",
    },
    PresetFamily {
        encoders: &["libaom-av1"],
        presets: AOM_PRESETS,
        default: "6",
    },
];

/// The presets `encoder` accepts and its default, or `None` for an encoder this build has no
/// opinion on (a name the catalog does not know).
pub fn preset_family(encoder: &str) -> Option<&'static PresetFamily> {
    PRESET_FAMILIES
        .iter()
        .find(|family| family.encoders.contains(&encoder))
}

/// The preset `encoder` should use instead of `preset`, or `None` when there is nothing to correct.
///
/// A preset belongs to an encoder family: `p5` is not a name x264 knows and `veryfast` is not one
/// NVENC does, yet both are what the other family's default writes. Empty means "the encoder's
/// default" (`ferrous_encode::catalog::preset_number`), which is valid for every encoder, and an
/// encoder this build does not know is left alone.
pub fn preset_correction(encoder: &str, preset: &str) -> Option<&'static str> {
    if preset.trim().is_empty() {
        return None;
    }
    let family = preset_family(encoder)?;
    (!family.presets.contains(&preset)).then_some(family.default)
}

/// Audio codec for a recording or replay.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum AudioCodec {
    Aac,
    Opus,
    Flac,
    Pcm,
}

impl AudioCodec {
    /// Every audio codec, in UI order.
    pub const ALL: [AudioCodec; 4] = [Self::Aac, Self::Opus, Self::Flac, Self::Pcm];
    /// A short display name for the codec, for the UI.
    pub fn label(self) -> &'static str {
        match self {
            Self::Aac => "AAC",
            Self::Opus => "Opus",
            Self::Flac => "FLAC (lossless)",
            Self::Pcm => "PCM (uncompressed)",
        }
    }
}

/// Container format for recordings and replays.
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
    /// Every recording format, in UI order.
    pub const ALL: [RecordingFormat; 6] = [
        Self::Mkv,
        Self::Mp4,
        Self::FragmentedMp4,
        Self::Mov,
        Self::MpegTs,
        Self::Flv,
    ];
    /// A display name for the recording format, noting which are crash-safe, for the UI.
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
    /// The file extension this format is written with.
    pub fn extension(self) -> &'static str {
        match self {
            Self::Mkv => "mkv",
            Self::Mp4 | Self::FragmentedMp4 => "mp4",
            Self::Mov => "mov",
            Self::MpegTs => "ts",
            Self::Flv => "flv",
        }
    }
    /// The FFmpeg muxer name this format maps to.
    pub fn ffmpeg_muxer(self) -> &'static str {
        match self {
            Self::Mkv => "matroska",
            Self::Mp4 | Self::FragmentedMp4 => "mp4",
            Self::Mov => "mov",
            Self::MpegTs => "mpegts",
            Self::Flv => "flv",
        }
    }

    /// Whether a file of this type keeps sound in `codec`, with the FFmpeg this app ships. The rest
    /// either refuse to be written, or (MPEG-TS) are written without a word and play silent.
    /// `ferrous-output`'s `every_file_type_keeps_what_it_says` checks this against FFmpeg.
    pub const fn holds_audio(self, codec: AudioCodec) -> bool {
        match self {
            Self::Mkv | Self::Mp4 | Self::FragmentedMp4 => true,
            Self::Mov => matches!(codec, AudioCodec::Aac | AudioCodec::Pcm),
            Self::MpegTs => matches!(codec, AudioCodec::Aac | AudioCodec::Opus),
            Self::Flv => !matches!(codec, AudioCodec::Pcm),
        }
    }

    /// `codec`, or the nearest one this file type can hold: lossless stays lossless where it can.
    pub const fn audio_for(self, codec: AudioCodec) -> AudioCodec {
        if self.holds_audio(codec) {
            return codec;
        }
        match (self, codec) {
            (Self::Mov, AudioCodec::Flac) => AudioCodec::Pcm,
            (Self::Flv, AudioCodec::Pcm) => AudioCodec::Flac,
            _ => AudioCodec::Aac,
        }
    }

    /// Whether a file of this type keeps the picture `encoder` makes. Only AV1 is a problem.
    pub fn holds_video(self, encoder: &str) -> bool {
        !(is_av1(encoder) && matches!(self, Self::Mov | Self::MpegTs))
    }

    /// This file type, or the nearest one that can hold what `encoder` makes.
    pub fn for_video(self, encoder: &str) -> RecordingFormat {
        match self {
            _ if self.holds_video(encoder) => self,
            Self::Mov => Self::Mp4,
            _ => Self::Mkv,
        }
    }
}

/// Whether an FFmpeg encoder name (`av1_nvenc`, `libsvtav1`, `libaom-av1`) makes AV1.
pub fn is_av1(encoder: &str) -> bool {
    encoder.contains("av1")
}

/// What the **primary** stream and recording are made for: the landscape canvas, the vertical one,
/// or one session of each.
///
/// This is the one switch: a destination's own `canvas` and the legacy
/// [`RecordSettings::vertical_too`] are derived from it at the engine boundary. Modes decide which
/// canvases exist (and therefore which one the compositor allocates) and how many output sessions a
/// start opens — `1 / 1 / 2` ([`Self::sessions`]).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OutputMode {
    /// The horizontal canvas is the primary picture. A vertical companion or a vertical destination
    /// is still possible, but is not the main output.
    #[default]
    Landscape,
    /// The vertical canvas is the primary picture (TikTok, Shorts, Reels). `video.vertical` must be
    /// set; the engine refuses to start a primary output without it.
    Vertical,
    /// One landscape primary **and** its vertical companion (a second encoder session).
    Both,
}

impl OutputMode {
    /// Every output mode, in UI order.
    pub const ALL: [OutputMode; 3] = [Self::Landscape, Self::Vertical, Self::Both];

    /// The label a settings control shows.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Landscape => "Landscape (16:9)",
            Self::Vertical => "Vertical (9:16)",
            Self::Both => "Both (one of each)",
        }
    }

    /// Output sessions a start opens: one per canvas the primary uses. `Both` is the only mode with
    /// two (the primary and its companion / the two primaries when streaming and recording).
    pub const fn sessions(self) -> usize {
        match self {
            Self::Landscape | Self::Vertical => 1,
            Self::Both => 2,
        }
    }

    /// Whether the primary output reads the vertical renderer.
    pub const fn primary_is_vertical(self) -> bool {
        matches!(self, Self::Vertical)
    }

    /// The vertical companion file is written only by `Both`: in `Vertical` the primary **is** the
    /// vertical file, so adding a second one would duplicate it.
    pub const fn writes_vertical_companion(self) -> bool {
        matches!(self, Self::Both)
    }

    /// The canvas the primary output is composed from, or `None` when `Vertical` was chosen without a
    /// vertical canvas ([`VideoSettings::vertical`]) — the engine turns that into the same clear
    /// refusal the destination path gives.
    pub fn primary_canvas(self, video: &VideoSettings) -> Option<(u32, u32)> {
        match self {
            Self::Vertical => video.vertical,
            Self::Landscape | Self::Both => Some((video.base_width, video.base_height)),
        }
    }

    /// The canvas a destination actually streams.
    ///
    /// `Vertical` has no landscape primary at all, so every destination follows the mode (its own
    /// `canvas` field is kept for old profiles but ignored). In `Landscape`/`Both` both canvases can
    /// exist and the destination's declared choice is honoured, which is what keeps a TikTok
    /// destination working beside a landscape stream.
    pub const fn destination_canvas(self, declared: Canvas) -> Canvas {
        match self {
            Self::Vertical => Canvas::Vertical,
            Self::Landscape | Self::Both => declared,
        }
    }
}

/// Which renderer to compose with: GPU when available, or CPU only.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum RendererMode {
    /// GPU when an adapter is available, otherwise CPU.
    #[default]
    Auto,
    Cpu,
}

/// Canvas, output size, frame rate and renderer settings.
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
    /// Works best when Ferrous runs as administrator. Off by default: on the
    /// machine that also plays the game it captures, grabbing the GPU's
    /// scheduling priority makes the game the streamer is playing worse.
    #[serde(default)]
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
            gpu_priority: false,
            zero_copy_encoding: true,
            // The serde default (`default = "yes"`) has been `true` since the read-back path was
            // measured at 19.3 % idle; this literal is what a *new* profile is created with, so it
            // must agree with it (it lagged behind when the serde default changed).
            gpu_preview: true,
            gpu_link_frames: false,
        }
    }
}

/// Where and how the primary stream is sent.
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

/// Where and how recordings are written.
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
    /// Legacy: request a second file off the vertical canvas (suffixed `-vertical`).
    ///
    /// **Derived at the engine boundary — do not set this expecting an effect.** The recording
    /// companion is decided by [`Settings::output`]: `Both` writes it, `Vertical` makes the primary
    /// file vertical (no companion), `Landscape` writes one landscape file. Kept so profiles written
    /// before the output mode still load; v2 migrates its value into `output`.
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

/// Desktop/mic capture devices, volumes, mutes and filters.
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

/// Replay-buffer length, format and stream-following behaviour.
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
    /// Start the buffer when a stream starts, and stop it when that stream ends.
    #[serde(default)]
    pub with_stream: bool,
    /// Leave a buffer that started with the stream running after the stream ends.
    #[serde(default)]
    pub keep_after_stream: bool,
}

impl Default for ReplaySettings {
    fn default() -> Self {
        Self {
            seconds: 30,
            format: RecordingFormat::Mp4,
            vertical_too: false,
            with_stream: false,
            keep_after_stream: false,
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
    /// Drops a named marker in the current recording (written to the chapter file on stop).
    AddMarker,
    ToggleVirtualCamera,
    ToggleStudioMode,
    NextScene,
    PreviousScene,
    /// The channel is silent except while the key is down.
    PushToTalk {
        channel: String,
    },
    /// The channel is silent while the key is down.
    PushToMute {
        channel: String,
    },
    VolumeUp {
        channel: String,
    },
    VolumeDown {
        channel: String,
    },
    /// Plays or pauses a media source.
    MediaPlayPause {
        scene: String,
        source: String,
    },
    MediaRestart {
        scene: String,
        source: String,
    },
    /// Scene changes cut from now on.
    UseCut,
    /// Scene changes fade from now on.
    UseFade,
    TogglePreview,
    OpenRecordings,
}

impl HotkeyAction {
    /// A display name for the action, for the UI.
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
            Self::AddMarker => "Add Recording Marker",
            Self::ToggleVirtualCamera => "Start/Stop Virtual Camera",
            Self::ToggleStudioMode => "Studio Mode",
            Self::NextScene => "Next Scene",
            Self::PreviousScene => "Previous Scene",
            Self::PushToTalk { .. } => "Push to Talk",
            Self::PushToMute { .. } => "Push to Mute",
            Self::VolumeUp { .. } => "Volume Up",
            Self::VolumeDown { .. } => "Volume Down",
            Self::MediaPlayPause { .. } => "Play/Pause Media",
            Self::MediaRestart { .. } => "Restart Media",
            Self::UseCut => "Use Cut",
            Self::UseFade => "Use Fade",
            Self::TogglePreview => "Preview",
            Self::OpenRecordings => "Open Recordings Folder",
        }
    }

    /// Every hotkey action that can be bound from the general hotkeys list (Soundboard pads are
    /// bound from the pad itself, so `PlaySound` is not here).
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
            Self::AddMarker,
            Self::ToggleVirtualCamera,
            Self::ToggleStudioMode,
            Self::NextScene,
            Self::PreviousScene,
            Self::PushToTalk {
                channel: "Mic/Aux".into(),
            },
            Self::PushToMute {
                channel: "Mic/Aux".into(),
            },
            Self::VolumeUp {
                channel: "Mic/Aux".into(),
            },
            Self::VolumeDown {
                channel: "Mic/Aux".into(),
            },
            Self::MediaPlayPause {
                scene: String::new(),
                source: String::new(),
            },
            Self::MediaRestart {
                scene: String::new(),
                source: String::new(),
            },
            Self::UseCut,
            Self::UseFade,
            Self::TogglePreview,
            Self::OpenRecordings,
        ]
    }
}

/// One key binding: the keys and the action they trigger.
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

/// The profile format this build writes, and the marker [`Settings::schema_version`] carries.
///
/// `0` is every profile saved by a build that predates the marker: it has never been migrated.
/// A document **newer** than this constant is never reinterpreted (a newer build may know defaults
/// this one does not).
pub const SCHEMA_VERSION: u32 = 3;

/// What this machine can do, for the few defaults whose right answer is not the same on every PC.
///
/// Filled by the engine (`Engine::hardware_facts`), which is the only place that can probe: the
/// compositor knows the adapter, and `ferrous-nvenc`'s `Api::load` says whether NVIDIA's encoder
/// driver is present. `ferrous-core` never probes anything itself, so a shell or a test can pass
/// [`HardwareFacts::unknown`] and get exactly [`Settings::default`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HardwareFacts {
    /// NVIDIA's encoder API loaded: the NVENC driver is present and new enough for this build. It
    /// does not by itself prove a session will open (that needs the compositor's device), which is
    /// why the first-run sheet still asks.
    pub nvenc: bool,
    /// The adapter the compositor draws on, as the renderer names it (`"GPU: NVIDIA GeForce RTX 4070
    /// Ti SUPER (Dx12)"`, or `"CPU"`).
    pub adapter: String,
    /// The adapter's vendor, classified from that name.
    pub vendor: GpuVendor,
}

impl HardwareFacts {
    /// Nothing detected: no NVENC, no adapter name. This is the machine-independent profile
    /// ([`Settings::default`]) and the answer for a caller that has not probed.
    pub const fn unknown() -> Self {
        Self {
            nvenc: false,
            adapter: String::new(),
            vendor: GpuVendor::Unknown,
        }
    }

    /// The vendor of an adapter from the renderer's description. A name match because the renderer
    /// exposes the adapter's name and backend, not wgpu's vendor id.
    pub fn vendor_of(adapter: &str) -> GpuVendor {
        let name = adapter.to_ascii_lowercase();
        if name.contains("nvidia") {
            GpuVendor::Nvidia
        } else if name.contains("amd") || name.contains("radeon") {
            GpuVendor::Amd
        } else if name.contains("intel") {
            GpuVendor::Intel
        } else if name.contains("microsoft") || name.contains("basic render") {
            GpuVendor::Microsoft
        } else if name.is_empty() || name.contains("cpu") {
            GpuVendor::Unknown
        } else {
            GpuVendor::Other
        }
    }
}

/// The GPU vendor behind [`HardwareFacts`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum GpuVendor {
    Nvidia,
    Amd,
    Intel,
    /// Microsoft's software adapter (WARP / Basic Render Driver): no hardware encoder at all.
    Microsoft,
    Other,
    /// Not probed, or the CPU compositor.
    #[default]
    Unknown,
}

impl GpuVendor {
    /// The vendor's name for the first-run sheet.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Nvidia => "NVIDIA",
            Self::Amd => "AMD",
            Self::Intel => "Intel",
            Self::Microsoft => "Microsoft (software)",
            Self::Other => "another vendor",
            Self::Unknown => "unknown",
        }
    }
}

/// Whether `path` holds a profile file. A first run has none (`Settings::load_or_default` returns a
/// fresh profile for a missing file), which is how the shell tells a new user from an existing one
/// before the profile is ever written (see [`Settings::wants_onboarding`]).
pub fn profile_exists(path: &Path) -> bool {
    path.is_file()
}

/// One schema migration a load applied to a profile (see [`Settings::load_or_default`]).
///
/// It is a note for the session, not part of the document: the log line and
/// [`Settings::migration_note`] are how the shell tells the user, once.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SettingsMigration {
    /// The version the document was written at.
    pub from: u32,
    /// The version this build writes ([`SCHEMA_VERSION`]).
    pub to: u32,
    /// The settings it moved to the new default, as `("key", "value")` pairs.
    pub changed: Vec<(&'static str, &'static str)>,
}

impl SettingsMigration {
    /// The log line's tail: `gpu_preview=true preview_max_fps=30`, or `no settings changed`.
    pub fn summary(&self) -> String {
        if self.changed.is_empty() {
            return "no settings changed".to_string();
        }
        self.changed
            .iter()
            .map(|(key, value)| format!("{key}={value}"))
            .collect::<Vec<_>>()
            .join(" ")
    }

    /// The same changes as a sentence, for [`Settings::migration_note`].
    fn sentence(&self) -> String {
        let mut parts = Vec::with_capacity(self.changed.len());
        for (key, value) in &self.changed {
            parts.push(match *key {
                "gpu_preview" => "GPU preview is now on (the old default was off)",
                "preview_max_fps" => {
                    "the preview is now capped at 30 fps (the old default was uncapped)"
                }
                "gpu_priority" => "GPU scheduling priority is now off (the old default had it on)",
                "stream.encoder.preset" => "the stream preset now matches its encoder",
                "record.encoder.preset" => "the recording preset now matches its encoder",
                "output" => match *value {
                    "vertical" => "this profile now records as vertical (9:16)",
                    "both" => {
                        "this profile now records as both (one landscape file and one vertical)"
                    }
                    _ => "this profile now records as landscape (16:9)",
                },
                other => return format!("{other} now has this version's default"),
            });
        }
        parts.join(", ")
    }
}

/// All user settings for one profile.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// The profile format this document was written at ([`SCHEMA_VERSION`]); `0` (an absent key)
    /// means it predates the marker, so it has never been migrated.
    ///
    /// The field default is deliberately `0`: serde's container `default` would otherwise take the
    /// value from `Settings::default()` (the *current* version) and an old file would look new.
    #[serde(default)]
    pub schema_version: u32,
    /// What the last load migrated, if it had to. In memory only — a note for this session, never
    /// written to the profile (see [`Settings::migration_note`]).
    #[serde(skip)]
    pub migration: Option<SettingsMigration>,
    pub video: VideoSettings,
    pub stream: StreamSettings,
    pub record: RecordSettings,
    /// What the primary stream and recording are made for (landscape, vertical, or both). Decides
    /// the primary canvas, the vertical companion and the number of output sessions; see
    /// [`OutputMode`]. Absent in an old profile: v2 migration derives it from `video.vertical` +
    /// `record.vertical_too`.
    #[serde(default)]
    pub output: OutputMode,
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

impl Default for Settings {
    /// A profile this build creates is already at [`SCHEMA_VERSION`], so it is never migrated.
    fn default() -> Self {
        Self {
            schema_version: SCHEMA_VERSION,
            migration: None,
            video: VideoSettings::default(),
            stream: StreamSettings::default(),
            record: RecordSettings::default(),
            output: OutputMode::default(),
            audio: AudioSettings::default(),
            ffmpeg_path: String::new(),
            replay: ReplaySettings::default(),
            hotkeys: Vec::new(),
            remote: RemoteSettings::default(),
            destinations: Vec::new(),
            links: Vec::new(),
            cpu_mode: crate::cpu::CpuMode::default(),
            ui: UiSettings::default(),
            recording_presets: Vec::new(),
            soundboard: SoundboardSettings::default(),
        }
    }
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

/// What the mixer keeps about a channel that has no device and no scene item of its own.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ChannelSettings {
    /// A name the person gave it; empty = the built-in one.
    pub name: String,
    pub volume: f32,
    pub muted: bool,
    pub tracks: u32,
    /// 0 off, 1 monitor only, 2 monitor and output.
    pub monitor: u8,
    pub delay_ms: u32,
    pub filters: crate::filters::AudioFilters,
}

impl Default for ChannelSettings {
    fn default() -> Self {
        Self {
            name: String::new(),
            volume: 1.0,
            muted: false,
            tracks: 1,
            monitor: 0,
            delay_ms: 0,
            filters: Default::default(),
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
    /// Its channel in the Audio Mixer.
    pub channel: ChannelSettings,
}

impl Default for SoundboardSettings {
    fn default() -> Self {
        Self {
            pads: Vec::new(),
            duck_db: 0.0,
            duck_channels: vec!["mic".into()],
            starters_added: false,
            channel: ChannelSettings::default(),
        }
    }
}

/// Whether a dock is docked to the layout, floating, or hidden.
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
    /// The same for the landscape preview.
    #[serde(default)]
    pub preview_detail: u8,
    /// Draw the preview at no more than 30 fps while another window (a game) is in front of Ferrous.
    /// Nobody watches a covered window at full rate, and on a single PC the preview's GPU and CPU
    /// time comes straight out of the game's.
    #[serde(default = "yes")]
    pub preview_slow_when_inactive: bool,
    /// One-time layout updates already applied to `layout` (1: the
    /// Properties dock closed when properties moved to the right-click menu).
    pub layout_rev: u32,
    /// Use the stacked layout while the window is taller than it is wide (a monitor on its side).
    /// `None` until the user has answered the offer.
    pub tall_layout: Option<bool>,
    /// Ask before a running stream is stopped by a click or a hotkey.
    pub confirm_stop: bool,
    /// Interface style id: `graphite` (Ferrous), `glass` (Nebula) or `broadcast` (Midnight). Old ids are mapped to one of these
    /// on load and written back, so a stale `thunderhead` can never linger in a profile.
    pub theme: String,
    /// Not used any more: the see-through panels of the old Studio Glass style.
    pub glass: u8,
    /// Not used any more: it was 0 for everybody, with no control. See `animations`.
    pub motion: u8,
    /// Short fades and slides when something opens, closes or lights up.
    #[serde(default = "yes")]
    pub animations: bool,
    /// Simple layout: only scenes, sources, preview, mixer and the big
    /// record / stream buttons. Off = every dock and menu.
    pub simple_mode: bool,
    /// The Advanced layout, parked here while Simple mode is on.
    pub advanced_layout: Option<String>,
    /// The app's own top bar takes the place of the Windows title bar. Off puts that one back.
    #[serde(default = "yes")]
    pub one_bar: bool,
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
    /// The first-run onboarding sheet (hardware, quality, summary) has been finished or skipped,
    /// or this profile predates it: never shown again. A profile this build *creates* starts with
    /// it false, so the sheet shows once; see `Settings::wants_onboarding`.
    #[serde(default)]
    pub onboarding_done: bool,
    /// Check for common problems when Start Recording / Start Streaming is clicked.
    pub preflight: bool,
    /// Eric's "Don't show this again": his warnings and tips stay hidden, blockers never do.
    #[serde(default)]
    pub eric_dismissed: bool,
    /// Draw Eric's idle sway, blinking and twitches. Off freezes him in a still pose.
    #[serde(default = "yes")]
    pub eric_animated: bool,
    /// Show Eric's one-line quips above the plain explanation. Off leaves the plain text only.
    #[serde(default = "yes")]
    pub eric_quips: bool,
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
            preview_detail: 0,
            preview_slow_when_inactive: true,
            layout_rev: 0,
            tall_layout: None,
            confirm_stop: true,
            theme: "graphite".into(),
            glass: 2,
            motion: 0,
            animations: true,
            simple_mode: true,
            advanced_layout: None,
            ui_scale: 1.0,
            high_contrast: false,
            meter_patterns: false,
            one_bar: true,
            reduce_motion: false,
            tour_done: false,
            onboarding_done: false,
            preflight: true,
            eric_dismissed: false,
            eric_animated: true,
            eric_quips: true,
            max_fps: 60,
            mixer_collapsed_groups: Vec::new(),
            check_updates: true,
        }
    }
}

/// How a Ferrous Link output encodes pictures for receivers.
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

/// What a Ferrous Link output sends: the program output, a scene, or one source.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum LinkSourceTarget {
    Program,
    Scene { name: String },
    Source { name: String },
}

/// One Ferrous Link output: target, codec, size, rate and port.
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
                quality: 88,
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
    /// Loads settings, migrating an older profile **once** and falling back to defaults (and
    /// logging) on any error so a corrupt file never prevents the app from starting.
    ///
    /// The migration marker is [`Settings::schema_version`]; a profile that predates it (`0`) is
    /// brought to [`SCHEMA_VERSION`] and the migrated document is written back atomically (previous
    /// save kept as `.json.bak`), so the next load is a plain read. A document already at (or
    /// newer than) this build's version is never rewritten.
    pub fn load_or_default(path: &Path) -> Self {
        let mut s = Self::read_profile(path);
        s.sanitize();
        s
    }

    /// [`Self::load_or_default`] before `sanitize`, so every branch (including the previous-save
    /// fallback) goes through the same range fixes.
    fn read_profile(path: &Path) -> Self {
        let text = match std::fs::read_to_string(path) {
            Ok(text) => text,
            // No profile yet: a fresh one is created at the current version, nothing to migrate.
            Err(_) => return Self::default(),
        };
        match migration::load(&text) {
            Ok((settings, write)) => {
                if let Some((migrated, change)) = write {
                    // Replace the file only through the atomic writer: a crash cannot leave half a
                    // profile, and the pre-migration document is kept as the `.bak` (the same rule
                    // as `save`). A failed write leaves the old file; the profile still loads
                    // migrated and the next start migrates it again (the migration is idempotent).
                    match crate::paths::write_atomic(path, &migrated, Some("json.bak")) {
                        Ok(()) if change.from == change.to => {
                            log::info!("settings: repaired: {}", change.summary())
                        }
                        Ok(()) => log::info!(
                            "settings: migrated v{} -> v{}: {}",
                            change.from,
                            change.to,
                            change.summary()
                        ),
                        Err(error) => log::warn!(
                            "settings: could not write the migrated profile ({error}); \
                             the old file is untouched and it will be migrated again next start"
                        ),
                    }
                }
                settings
            }
            Err(error) => {
                // The last good save, if there is one, beats starting from scratch. It is migrated
                // in memory only: the damaged file below is deliberately left alone.
                if let Some(old) = std::fs::read_to_string(path.with_extension("json.bak"))
                    .ok()
                    .and_then(|backup| migration::load(&backup).ok().map(|(s, _)| s))
                {
                    let _ = std::fs::copy(path, path.with_extension("json.bad"));
                    log::warn!("settings file is invalid ({error}); restored the previous save");
                    return old;
                }
                // Keep the damaged file instead of silently overwriting it
                // with defaults the next time settings are saved.
                let bad = path.with_extension("json.bad");
                let kept = std::fs::copy(path, &bad).is_ok();
                log::warn!(
                    "settings file is invalid ({error}); using defaults{}",
                    if kept {
                        format!(", the old file is kept as {}", bad.display())
                    } else {
                        String::new()
                    }
                );
                Self::default()
            }
        }
    }

    /// What the last load migrated, as one sentence the shell can show once, or `None` when the
    /// profile was already current (or only its marker moved).
    pub fn migration_note(&self) -> Option<String> {
        let migration = self.migration.as_ref()?;
        if migration.changed.is_empty() {
            return None;
        }
        if migration.from == migration.to {
            // A value repair at the current version (an encoder whose preset it does not accept):
            // nothing moved between schema versions, so do not claim one did.
            return Some(format!(
                "Ferrous Studio corrected this profile: {}. Change it back in Settings if you had \
                 set it yourself.",
                migration.sentence()
            ));
        }
        Some(format!(
            "This profile was updated to version {}: {}. Change it back in Settings if you had set \
             it yourself.",
            migration.to,
            migration.sentence()
        ))
    }

    /// Output sessions a start opens in this profile: `1 / 1 / 2` for
    /// [`OutputMode::Landscape`]/[`OutputMode::Vertical`]/[`OutputMode::Both`]. The shell can show
    /// this before anything starts (NVENC's session budget is per process).
    pub const fn output_sessions(&self) -> usize {
        self.output.sessions()
    }

    /// Applies the schema migration to this profile and to `document` in place: the version marker
    /// is written and every value the migration moves changes in both, so a caller that hands a
    /// profile to another shell writes exactly what [`Self::load_or_default`] would have.
    ///
    /// `None` when the document is already at this build's version, or **newer** than it (a newer
    /// document is never reinterpreted: the caller decides whether to refuse it or leave it alone).
    ///
    /// This is the one implementation: `load_or_default` calls it, and the Qt shell's profile import
    /// (`ferrous-migrate-ffi`) calls it instead of re-deriving the defaults, so the two shells can
    /// never disagree about what a profile version means.
    pub fn migrate(&mut self, document: &mut serde_json::Value) -> Option<SettingsMigration> {
        migration::apply(self, document)
    }

    /// The encoder family and preset a machine with/without NVENC should use. The one place the
    /// pair is decided, so [`Self::recommended`], [`Self::restore_recommended`] and the first-run
    /// sheet cannot disagree.
    ///
    /// `h264_nvenc` + `p5` when NVIDIA's encoder is there: the measured zero-copy path (in-process
    /// NVENC, no CPU conversion, no read-back — `PIPELINE-REBUILD-BRIEF` D1/D2, `GPU-BUDGET`). Plain
    /// `libx264` + `veryfast` otherwise: the portable choice that works on every machine and is the
    /// one this build has always shipped. HEVC/AV1 are offered in Settings, not chosen for you:
    /// H.264 plays everywhere and every streaming service accepts it.
    pub const fn encoder_for(nvenc: bool) -> (&'static str, &'static str) {
        if nvenc {
            ("h264_nvenc", "p5")
        } else {
            ("libx264", "veryfast")
        }
    }

    /// The profile a **new machine** gets: [`Self::default`] with the hardware-gated fields set for
    /// `facts`. Pure — the caller probes the machine (the engine's `hardware_facts`) and passes the
    /// answer in; nothing here touches the engine, the GPU or a file.
    ///
    /// Only the encoder family and its preset differ by machine (both outputs); everything else in
    /// the profile is the same on every PC. `recommended(&HardwareFacts::unknown())` is exactly
    /// [`Self::default`], so a caller with no probe gets today's profile.
    pub fn recommended(facts: &HardwareFacts) -> Self {
        let mut settings = Self::default();
        settings.set_encoder_for(facts.nvenc);
        settings
    }

    /// Whether this profile should get the first-run onboarding sheet. `profile_existed` is
    /// [`profile_exists`]'s answer for the profile file at startup: an existing profile is never
    /// shown the sheet (it predates it), and a profile it was finished or skipped on is not either.
    pub fn wants_onboarding(&self, profile_existed: bool) -> bool {
        !profile_existed && !self.ui.onboarding_done
    }

    /// Rewrites a preset the encoder does not accept to that encoder's catalog default, and returns
    /// the paths it changed with the values they now hold.
    ///
    /// This is the same rule the Settings editor applies when the encoder changes
    /// ([`preset_correction`]); the load path runs it once for profiles saved while the two could
    /// drift (`h264_nvenc` with x264's `veryfast`: FFmpeg then rejects `-preset veryfast`, and the
    /// recording dies at start). A preset the encoder lists, and an empty preset ("the encoder's
    /// default"), are left alone.
    pub fn repair_encoder_presets(&mut self) -> Vec<(&'static str, &'static str)> {
        let mut changed = Vec::new();
        for (path, encoder) in [
            ("stream.encoder.preset", &mut self.stream.encoder),
            ("record.encoder.preset", &mut self.record.encoder),
        ] {
            if let Some(default) = preset_correction(&encoder.encoder, &encoder.preset) {
                encoder.preset = default.to_string();
                changed.push((path, default));
            }
        }
        changed
    }

    /// Moves the hardware-gated fields that are **still at the portable default** to this machine's
    /// recommended value, and leaves everything else alone: a value the user has chosen (a different
    /// encoder, a preset of their own) is never touched. Returns the paths it changed, for the
    /// "Restored: …" line.
    ///
    /// This is the existing-user counterpart of [`Self::recommended`]: opt-in, from Settings, and
    /// limited to the fields a machine can change the right answer for.
    pub fn restore_recommended(&mut self, facts: &HardwareFacts) -> Vec<&'static str> {
        let (encoder, preset) = Self::encoder_for(facts.nvenc);
        let portable = Self::default();
        let mut changed = Vec::new();
        for (path, current, default) in [
            (
                "stream.encoder",
                &mut self.stream.encoder,
                &portable.stream.encoder,
            ),
            (
                "record.encoder",
                &mut self.record.encoder,
                &portable.record.encoder,
            ),
        ] {
            let untouched = current.encoder == default.encoder && current.preset == default.preset;
            let different = current.encoder != encoder || current.preset != preset;
            if untouched && different {
                current.encoder = encoder.to_string();
                current.preset = preset.to_string();
                changed.push(path);
            }
        }
        changed
    }

    /// Sets the hardware-gated pair on both outputs (see [`Self::encoder_for`]): what
    /// [`Self::recommended`] applies and what the first-run sheet re-applies when the answer to
    /// "do you have an NVIDIA GPU?" changes.
    pub fn set_encoder_for(&mut self, nvenc: bool) {
        let (encoder, preset) = Self::encoder_for(nvenc);
        for output in [&mut self.stream.encoder, &mut self.record.encoder] {
            output.encoder = encoder.to_string();
            output.preset = preset.to_string();
        }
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
        // "Reduce motion" was its own switch; it is now Animations, off.
        if std::mem::take(&mut u.reduce_motion) {
            u.motion = 0;
            u.animations = false;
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

    /// Saves the settings to `path` atomically, keeping the previous file as `.json.bak`.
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

    /// The file type and sound format a recording really uses: the chosen ones, unless they can't go
    /// together or can't hold the encoder's picture. Settings says so where they are chosen; this
    /// covers a profile that was saved with such a pair, so it never costs a recording.
    pub fn recording_container(&self) -> (RecordingFormat, AudioCodec) {
        let encoder = &self.effective_record_encoder().encoder;
        let format = self.record.format.for_video(encoder);
        (format, format.audio_for(self.record.audio_codec))
    }

    /// The replay buffer's encoder: the recording's, but never AV1. The buffer is a ring of MPEG-TS
    /// pieces, which can't hold it, and a clip saved from one could not be written. The same card's
    /// HEVC encoder takes its place, or x264 for a software one.
    pub fn replay_encoder(&self) -> EncoderSettings {
        let mut e = self.effective_record_encoder().clone();
        if !is_av1(&e.encoder) {
            return e;
        }
        if let Some(card) = e.encoder.strip_prefix("av1_") {
            e.encoder = format!("hevc_{card}");
        } else {
            e.encoder = "libx264".into();
            // Software AV1 counts quality to 63, x264 to 51.
            e.quality = e.quality * 51 / 63;
        }
        // Options written for the other encoder would stop this one from starting.
        e.custom_args.clear();
        if let Some(preset) = preset_correction(&e.encoder, &e.preset) {
            e.preset = preset.into();
        }
        e
    }
}

/// Which canvas a destination streams: the main (landscape) or vertical canvas.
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
    /// The canvas this destination streams.
    ///
    /// **Derived at the engine boundary — do not set this expecting an effect in `Vertical` mode.**
    /// `Settings::output` decides: in `Vertical` every destination streams the vertical canvas
    /// ([`OutputMode::destination_canvas`]), because there is no landscape primary; `Landscape` and
    /// `Both` honour this value as before.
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

/// The settings schema: one idempotent step per profile version.
///
/// **Why a version and not a per-field "have I migrated this?" flag.** A field default cannot tell
/// "never written" from "written with the old default", and a flag per field would multiply. One
/// integer on the document answers "has this profile been through the current migration?" in one
/// place, is written with the document, and a build that knows a newer version refuses to touch it.
///
/// **The presence rule.** The marker is only half of it: whether a *value* was ever chosen needs the
/// raw JSON, because `serde`'s `default` cannot tell an absent key from a present one. `load` keeps
/// the parsed document (`serde_json::Value`) beside the `Settings` and asks it
/// (`/video/gpu_preview`, `/ui/preview_max_fps`, `/video/gpu_priority`) for **presence**:
///
/// | in a `v0` profile | reads as | migrated to | recorded |
/// |---|---|---|---|
/// | key absent | never expressed a preference (serde's own default is already the new value) | the new default | no |
/// | key present, old default (`false` / `0` / `true`) | what the old build wrote on **every** save | the new default | yes |
/// | key present, anything else | the user's own value | untouched | no |
///
/// A pre-marker profile cannot be read any other way: the old build serialised the whole struct, so
/// its `gpu_preview` was `false` whether the box was never touched or deliberately unticked, and the
/// two files are byte-identical. The migration therefore moves the *old default* (the measured
/// read-back path, `GPU-BUDGET.md`, `POLISH-LEDGER.md` §1) and says so: one `log::info!` line and
/// [`Settings::migration_note`], which the shell can show once with the Settings page behind it.
/// Once the marker is written the value is the user's for good: a profile at the current version
/// keeps `gpu_preview: false`, `preview_max_fps: 0` or `gpu_priority: true` exactly as written.
/// `v3` applies the same presence rule to `/video/gpu_priority`: the old build wrote `true` on every
/// save, so a present `true` moves to `false` and is reported; a present `false` is the new default
/// and is left alone.
mod migration {
    use super::{OutputMode, Settings, SettingsMigration, SCHEMA_VERSION};
    use serde_json::Value;

    /// Parses `text` and applies every migration and repair the document needs. `Some` carries the
    /// text to write back and what changed.
    pub(super) fn load(
        text: &str,
    ) -> Result<(Settings, Option<(String, SettingsMigration)>), serde_json::Error> {
        let mut document: Value = serde_json::from_str(text)?;
        let mut settings: Settings = serde_json::from_str(text)?;
        let Some(change) = apply(&mut settings, &mut document) else {
            return Ok((settings, None));
        };
        settings.migration = Some(change.clone());
        // The document, not the struct, is written: an unknown key a hand-edited (or newer) profile
        // carries survives the migration, and the app's own next save normalises it.
        let text = serde_json::to_string_pretty(&document)?;
        Ok((settings, Some((text, change))))
    }

    /// v0 -> v1, v1 -> v2, v2 -> v3 and any later step, plus the encoder/preset repair (which is not
    /// version-gated). `None` when the document is already current (or newer) and nothing needed
    /// repairing.
    pub(super) fn apply(
        settings: &mut Settings,
        document: &mut Value,
    ) -> Option<SettingsMigration> {
        let from = settings.schema_version;
        if from > SCHEMA_VERSION {
            // A newer document is never reinterpreted.
            return None;
        }
        let mut changed: Vec<(&'static str, &'static str)> = Vec::new();
        if from < 1 {
            // v1: the two defaults the measurements moved (`a98b95d`). Each is migrated only when it
            // is the old default, and only when the key exists to say so is it reported as changed.
            //
            // A `false` here is the old default: the old build serialised the whole struct, so it is
            // what a profile that never touched the box holds *and* what a deliberate off holds. It
            // moves (the measurements above make it the product default) and is reported, so the
            // user can put it back. An absent key needs no work: serde's `default = "yes"` already
            // read it as this version's value and no preference was ever expressed to report.
            if let Some(Value::Bool(false)) = document.pointer("/video/gpu_preview") {
                settings.video.gpu_preview = true;
                put(document, &["video", "gpu_preview"], Value::Bool(true));
                changed.push(("gpu_preview", "true"));
            }
            // `0` is the old default ("follow the canvas"); any other cap is the user's and stays.
            if document
                .pointer("/ui/preview_max_fps")
                .and_then(Value::as_u64)
                == Some(0)
            {
                settings.ui.preview_max_fps = 30;
                put(document, &["ui", "preview_max_fps"], Value::from(30));
                changed.push(("preview_max_fps", "30"));
            }
        }
        if from < 2 {
            // v2: one output mode replaces the pile of switches. The old profile's *behaviour* is
            // the rule, not its field names: a vertical canvas plus `record.vertical_too` meant
            // "landscape file and a vertical twin", which is exactly `Both`; everything else was a
            // landscape primary (a vertical *destination* is not the primary and stays a
            // destination). The legacy fields are kept untouched for older builds to read.
            let mode = if settings.video.vertical.is_some() && settings.record.vertical_too {
                OutputMode::Both
            } else {
                OutputMode::Landscape
            };
            settings.output = mode;
            put(
                document,
                &["output"],
                Value::from(match mode {
                    OutputMode::Landscape => "landscape",
                    OutputMode::Vertical => "vertical",
                    OutputMode::Both => "both",
                }),
            );
            // Always reported: the mode is new, so "what this profile now does" is exactly what
            // the user needs to see once. (A value that matches the default is still a decision.)
            changed.push((
                "output",
                match mode {
                    OutputMode::Landscape => "landscape",
                    OutputMode::Vertical => "vertical",
                    OutputMode::Both => "both",
                },
            ));
        }
        if from < 3 {
            // v3: GPU scheduling priority is off by default. The old build wrote `true` on every
            // save, exactly as with `gpu_preview`, so a present `true` is the old default and moves;
            // a present `false` is already this version's value and is not reported. The move is
            // reported so a user who meant to keep it can turn it back on (it applies immediately).
            if let Some(Value::Bool(true)) = document.pointer("/video/gpu_priority") {
                settings.video.gpu_priority = false;
                put(document, &["video", "gpu_priority"], Value::Bool(false));
                changed.push(("gpu_priority", "false"));
            }
        }
        // Not version-gated: a preset its encoder does not accept is wrong at every version (the
        // engine's start funnel now patches it, but the profile must not hold the pairing either).
        // The rule lives in exactly one place, `Settings::repair_encoder_presets`; this loop only
        // mirrors what that moved into the document it is about to write.
        for (path, default) in settings.repair_encoder_presets() {
            let root = path
                .split('.')
                .next()
                .expect("a dotted settings path from repair_encoder_presets");
            put(document, &[root, "encoder", "preset"], Value::from(default));
            changed.push((path, default));
        }
        if from == SCHEMA_VERSION && changed.is_empty() {
            // Nothing moved and the version is already current: the document is not rewritten.
            return None;
        }
        settings.schema_version = SCHEMA_VERSION;
        if let Some(object) = document.as_object_mut() {
            object.insert("schema_version".into(), Value::from(SCHEMA_VERSION));
        }
        Some(SettingsMigration {
            from,
            to: SCHEMA_VERSION,
            changed,
        })
    }

    /// Writes `value` at `path` in `document`, when that parent object is there (it always is for a
    /// value that was just read from it).
    fn put(document: &mut Value, path: &[&str], value: Value) {
        let Some((last, parents)) = path.split_last() else {
            return;
        };
        let mut here = document;
        for key in parents {
            let Some(next) = here.get_mut(*key) else {
                return;
            };
            here = next;
        }
        if let Some(object) = here.as_object_mut() {
            object.insert((*last).into(), value);
        }
    }
}

#[cfg(test)]
mod migration_tests {
    use super::*;

    /// A profile file in a directory of its own (tests run in parallel).
    fn profile(tag: &str, text: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("ferrous-migrate-{}-{tag}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("Default.json");
        std::fs::write(&path, text).unwrap();
        path
    }

    fn on_disk(path: &Path) -> serde_json::Value {
        serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
    }

    fn no_temp_file(path: &Path) {
        let name = format!("{}.tmp", path.file_name().unwrap().to_string_lossy());
        assert!(
            !path.with_file_name(name).exists(),
            "the atomic write left a .tmp file behind"
        );
    }

    /// A profile from before the marker (`v0`) whose keys are absent: nobody ever expressed a
    /// preference there, and `serde`'s own defaults are already the new ones. The marker is what
    /// moves, and the document gains nothing else.
    #[test]
    fn a_v0_profile_without_the_keys_moves_to_the_current_version() {
        let path = profile(
            "absent",
            r#"{"video":{"fps":50},"ui":{"preview_enabled":true}}"#,
        );
        let s = Settings::load_or_default(&path);
        assert_eq!(s.schema_version, SCHEMA_VERSION);
        assert!(s.video.gpu_preview, "absent: serde's `default = \"yes\"`");
        assert_eq!(s.ui.preview_max_fps, 30, "absent: the new default");
        assert_eq!(s.video.fps, 50, "everything else is kept");
        let migration = s.migration.as_ref().expect("the marker moved");
        assert_eq!((migration.from, migration.to), (0, SCHEMA_VERSION));
        assert_eq!(
            migration.changed,
            vec![("output", "landscape")],
            "no setting a user had was moved; only the new mode was derived"
        );
        let note = s
            .migration_note()
            .expect("the shell is told what the profile now records as");
        assert!(note.contains("records as landscape"), "{note}");
        let disk = on_disk(&path);
        assert_eq!(disk["schema_version"].as_u64(), Some(SCHEMA_VERSION as u64));
        assert_eq!(disk["output"], "landscape");
        assert_eq!(disk["video"]["fps"], 50);
        assert!(
            disk["video"].get("gpu_preview").is_none(),
            "an absent key is not materialised by the migration"
        );
        no_temp_file(&path);
    }

    /// The case this exists for: a real pre-marker profile. The old build wrote `false` and `0` on
    /// every save, so those are the old defaults - they move, and the move is reported (log line and
    /// [`Settings::migration_note`]), because the file alone cannot prove a deliberate `false`.
    #[test]
    fn the_old_defaults_are_migrated_and_reported() {
        let path = profile(
            "old-defaults",
            r#"{"video":{"gpu_preview":false,"fps":60},"ui":{"preview_max_fps":0}}"#,
        );
        let s = Settings::load_or_default(&path);
        assert!(s.video.gpu_preview);
        assert_eq!(s.ui.preview_max_fps, 30);
        let migration = s.migration.as_ref().expect("migrated");
        assert_eq!(
            migration.changed,
            vec![
                ("gpu_preview", "true"),
                ("preview_max_fps", "30"),
                ("output", "landscape")
            ]
        );
        assert_eq!(
            migration.summary(),
            "gpu_preview=true preview_max_fps=30 output=landscape"
        );
        let note = s.migration_note().expect("a note the shell can show once");
        assert!(note.contains("GPU preview"), "{note}");
        assert!(note.contains("30 fps"), "{note}");
        let disk = on_disk(&path);
        assert_eq!(disk["video"]["gpu_preview"], true);
        assert_eq!(disk["ui"]["preview_max_fps"], 30);
        assert_eq!(disk["video"]["fps"], 60);
        assert_eq!(disk["schema_version"].as_u64(), Some(SCHEMA_VERSION as u64));
        no_temp_file(&path);
    }

    /// Each key is judged on its own: the value already at the new default is not reported, and a
    /// value that is not the old default is never touched.
    #[test]
    fn each_key_is_judged_on_its_own() {
        // gpu_preview absent (nothing to report), the fps cap at its old default 0 (migrated).
        let s = Settings::load_or_default(&profile(
            "fps-only",
            r#"{"video":{"fps":60},"ui":{"preview_max_fps":0}}"#,
        ));
        assert!(s.video.gpu_preview);
        assert_eq!(s.ui.preview_max_fps, 30);
        assert_eq!(
            s.migration.as_ref().unwrap().changed,
            vec![("preview_max_fps", "30"), ("output", "landscape")]
        );

        // The old `false` (migrated), a cap the user set (kept).
        let s = Settings::load_or_default(&profile(
            "gpu-only",
            r#"{"video":{"gpu_preview":false},"ui":{"preview_max_fps":144}}"#,
        ));
        assert!(s.video.gpu_preview);
        assert_eq!(s.ui.preview_max_fps, 144, "a cap the user set is kept");
        assert_eq!(
            s.migration.as_ref().unwrap().changed,
            vec![("gpu_preview", "true"), ("output", "landscape")]
        );
    }

    /// Once the marker is written, an explicit `false` (or an explicit `0`) is the user's: a `v1`
    /// profile is read exactly as written and never rewritten.
    #[test]
    fn a_current_profile_is_never_rewritten() {
        let text = format!(
            r#"{{"schema_version":{SCHEMA_VERSION},"video":{{"gpu_preview":false}},"ui":{{"preview_max_fps":0}}}}"#
        );
        let path = profile("current", &text);
        let s = Settings::load_or_default(&path);
        assert!(!s.video.gpu_preview, "a deliberate off stays off");
        assert_eq!(s.ui.preview_max_fps, 0, "a deliberate 0 stays 0");
        assert!(s.migration.is_none());
        assert!(s.migration_note().is_none());
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            text,
            "a current profile is not rewritten"
        );
    }

    /// v3: the old build wrote `gpu_priority: true` on every save, so a present `true` is the old
    /// default. It moves to off and the move is reported; a present `false` is already the new value.
    #[test]
    fn the_old_gpu_priority_default_moves_off_and_is_reported() {
        let path = profile(
            "gpu-priority-old",
            r#"{"video":{"gpu_priority":true,"fps":60}}"#,
        );
        let s = Settings::load_or_default(&path);
        assert!(!s.video.gpu_priority, "the old default moves to off");
        let migration = s.migration.as_ref().expect("migrated");
        assert!(
            migration.changed.contains(&("gpu_priority", "false")),
            "{:?}",
            migration.changed
        );
        let note = s.migration_note().expect("the shell is told");
        assert!(note.contains("scheduling priority"), "{note}");
        let disk = on_disk(&path);
        assert_eq!(disk["video"]["gpu_priority"], false);
        assert_eq!(disk["video"]["fps"], 60, "nothing else moves");
    }

    /// A profile at the current version keeps an explicit on: the migration never touches it again.
    #[test]
    fn a_current_profile_keeps_an_explicit_gpu_priority() {
        let text =
            format!(r#"{{"schema_version":{SCHEMA_VERSION},"video":{{"gpu_priority":true}}}}"#);
        let path = profile("gpu-priority-current", &text);
        let s = Settings::load_or_default(&path);
        assert!(s.video.gpu_priority, "a deliberate on stays on");
        assert!(s.migration.is_none());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), text);
    }

    /// A profile from a newer build is not reinterpreted by this one.
    #[test]
    fn a_newer_profile_is_not_reinterpreted() {
        let text = format!(
            r#"{{"schema_version":{},"video":{{"gpu_preview":false}}}}"#,
            SCHEMA_VERSION + 1
        );
        let path = profile("newer", &text);
        let s = Settings::load_or_default(&path);
        assert!(!s.video.gpu_preview);
        assert!(s.migration.is_none());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), text);
    }

    /// A damaged profile falls back (to current defaults) without losing the file.
    #[test]
    fn a_damaged_profile_keeps_its_file() {
        let path = profile("damaged", "{ this is not json");
        let s = Settings::load_or_default(&path);
        assert_eq!(s.schema_version, SCHEMA_VERSION);
        assert!(s.video.gpu_preview);
        assert_eq!(s.ui.preview_max_fps, 30);
        assert!(s.migration.is_none());
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "{ this is not json",
            "the damaged file is not overwritten"
        );
        assert_eq!(
            std::fs::read_to_string(path.with_extension("json.bad")).unwrap(),
            "{ this is not json",
            "and it is kept as .bad"
        );
        no_temp_file(&path);
    }

    /// Migrating once is enough: the second load is a plain read and writes nothing.
    #[test]
    fn the_migration_is_idempotent() {
        let path = profile(
            "once",
            r#"{"video":{"gpu_preview":false},"ui":{"preview_max_fps":0}}"#,
        );
        let first = Settings::load_or_default(&path);
        let migrated = std::fs::read_to_string(&path).unwrap();
        let second = Settings::load_or_default(&path);
        assert!(
            second.migration.is_none(),
            "the second load is a plain read"
        );
        assert!(second.migration_note().is_none());
        assert_eq!(second.video.gpu_preview, first.video.gpu_preview);
        assert_eq!(second.ui.preview_max_fps, first.ui.preview_max_fps);
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            migrated,
            "the file is not rewritten a second time"
        );
        no_temp_file(&path);
    }

    /// The write is the atomic one and keeps the pre-migration document as the `.bak`.
    #[test]
    fn the_write_is_atomic_and_keeps_the_previous_save() {
        let before = r#"{"video":{"gpu_preview":false},"ui":{"preview_max_fps":0}}"#;
        let path = profile("backup", before);
        let _ = Settings::load_or_default(&path);
        assert_eq!(
            std::fs::read_to_string(path.with_extension("json.bak")).unwrap(),
            before,
            "the pre-migration profile is the backup"
        );
        no_temp_file(&path);
    }

    /// A key this build does not know survives: the migration edits the document, not the struct.
    #[test]
    fn unknown_keys_survive_the_migration() {
        let path = profile(
            "unknown",
            r#"{"video":{"gpu_preview":false},"ui":{"preview_max_fps":0},"from_the_future":{"x":[1,2]}}"#,
        );
        let _ = Settings::load_or_default(&path);
        let disk = on_disk(&path);
        assert_eq!(disk["from_the_future"]["x"][1], 2);
        assert_eq!(disk["video"]["gpu_preview"], true);
    }

    /// A profile that pairs an encoder with another family's preset is corrected once, reported
    /// through the one-time note, and written back; the second load is a plain read.
    #[test]
    fn a_mismatched_preset_is_corrected_once_and_reported() {
        let text = format!(
            r#"{{"schema_version":{SCHEMA_VERSION},"stream":{{"encoder":{{"encoder":"h264_nvenc","preset":"veryfast"}}}},"record":{{"encoder":{{"encoder":"libx264","preset":"p5"}}}}}}"#
        );
        let path = profile("preset", &text);
        let s = Settings::load_or_default(&path);
        assert_eq!(s.stream.encoder.preset, "p5");
        assert_eq!(s.record.encoder.preset, "veryfast");
        assert_eq!(s.schema_version, SCHEMA_VERSION);
        let migration = s.migration.as_ref().expect("repaired");
        assert_eq!(
            (migration.from, migration.to),
            (SCHEMA_VERSION, SCHEMA_VERSION),
            "a value repair at the current version does not claim a version move"
        );
        assert_eq!(
            migration.changed,
            vec![
                ("stream.encoder.preset", "p5"),
                ("record.encoder.preset", "veryfast")
            ]
        );
        let note = s.migration_note().expect("the note");
        assert!(
            note.starts_with("Ferrous Studio corrected this profile"),
            "{note}"
        );
        assert!(
            note.contains("the stream preset now matches its encoder"),
            "{note}"
        );
        assert!(
            note.contains("the recording preset now matches its encoder"),
            "{note}"
        );
        let disk = on_disk(&path);
        assert_eq!(disk["stream"]["encoder"]["preset"], "p5");
        assert_eq!(disk["record"]["encoder"]["preset"], "veryfast");
        assert_eq!(disk["schema_version"].as_u64(), Some(SCHEMA_VERSION as u64));

        // Once: the second load changes nothing and does not rewrite the file.
        let repaired = std::fs::read_to_string(&path).unwrap();
        let again = Settings::load_or_default(&path);
        assert!(again.migration.is_none());
        assert!(again.migration_note().is_none());
        assert_eq!(again.stream.encoder.preset, "p5");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), repaired);
        no_temp_file(&path);
    }

    /// A profile whose presets already match their encoders is not rewritten at all.
    #[test]
    fn a_matching_profile_is_not_rewritten() {
        let text = format!(
            r#"{{"schema_version":{SCHEMA_VERSION},"stream":{{"encoder":{{"encoder":"h264_nvenc","preset":"p5"}}}},"record":{{"encoder":{{"encoder":"libx264","preset":"veryfast"}}}}}}"#
        );
        let path = profile("preset-ok", &text);
        let s = Settings::load_or_default(&path);
        assert!(s.migration.is_none());
        assert!(s.migration_note().is_none());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), text);
        no_temp_file(&path);
    }

    /// A preset the new encoder *does* list is not a mismatch, and an empty preset means "the
    /// encoder's default", which every encoder accepts.
    #[test]
    fn a_listed_or_empty_preset_is_kept() {
        let text = format!(
            r#"{{"schema_version":{SCHEMA_VERSION},"stream":{{"encoder":{{"encoder":"libx265","preset":"veryfast"}}}},"record":{{"encoder":{{"encoder":"h264_nvenc","preset":""}}}}}}"#
        );
        let path = profile("preset-listed", &text);
        let s = Settings::load_or_default(&path);
        assert_eq!(
            s.stream.encoder.preset, "veryfast",
            "libx265 lists veryfast"
        );
        assert_eq!(s.record.encoder.preset, "", "empty = the encoder's default");
        assert!(s.migration.is_none());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), text);
    }

    /// A pre-marker profile needing both the v1 defaults and the preset repair gets one note.
    #[test]
    fn a_v0_profile_gets_the_defaults_and_the_preset_in_one_note() {
        let path = profile(
            "preset-v0",
            r#"{"stream":{"encoder":{"encoder":"h264_nvenc","preset":"veryfast"}}}"#,
        );
        let s = Settings::load_or_default(&path);
        assert_eq!(s.stream.encoder.preset, "p5");
        assert_eq!(s.schema_version, SCHEMA_VERSION);
        let migration = s.migration.as_ref().expect("migrated");
        assert_eq!((migration.from, migration.to), (0, SCHEMA_VERSION));
        assert_eq!(
            migration.changed,
            vec![("output", "landscape"), ("stream.encoder.preset", "p5")],
            "the v1 defaults were already right, so only the mode and the preset moved"
        );
        let note = s.migration_note().expect("the note");
        assert!(note.contains("updated to version"), "{note}");
        assert!(note.contains("the stream preset"), "{note}");
        assert_eq!(on_disk(&path)["stream"]["encoder"]["preset"], "p5");
    }

    #[test]
    fn a_missing_profile_is_current_and_writes_nothing() {
        let dir = std::env::temp_dir().join(format!("ferrous-fresh-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("New.json");
        let s = Settings::load_or_default(&path);
        assert_eq!(s.schema_version, SCHEMA_VERSION);
        assert!(
            s.video.gpu_preview,
            "a fresh profile gets the measured default"
        );
        assert_eq!(s.ui.preview_max_fps, 30);
        assert_eq!(
            s.output,
            OutputMode::Landscape,
            "a new profile is landscape"
        );
        assert!(s.migration.is_none());
        assert!(!path.exists(), "loading a missing profile writes nothing");
        // And what it saves is already the current version, with no session note in the document.
        s.save(&path).unwrap();
        let disk = on_disk(&path);
        assert_eq!(disk["schema_version"].as_u64(), Some(SCHEMA_VERSION as u64));
        assert!(
            disk.get("migration").is_none(),
            "the migration note is never written to the profile"
        );
    }

    /// v1 -> v2, direction one: the old "also record 9:16" profile meant a landscape file *and* a
    /// vertical twin. That is exactly `Both`, and the note says so.
    #[test]
    fn a_v1_profile_recording_a_vertical_companion_becomes_both() {
        let path = profile(
            "v1-both",
            r#"{"schema_version":1,"video":{"vertical":[1080,1920]},"record":{"vertical_too":true}}"#,
        );
        let s = Settings::load_or_default(&path);
        assert_eq!(s.output, OutputMode::Both);
        assert_eq!(s.output_sessions(), 2);
        let migration = s.migration.as_ref().expect("migrated to v2");
        assert_eq!((migration.from, migration.to), (1, SCHEMA_VERSION));
        assert_eq!(migration.changed, vec![("output", "both")]);
        let note = s.migration_note().expect("the one-time note");
        assert!(note.contains("records as both"), "{note}");
        let disk = on_disk(&path);
        assert_eq!(disk["schema_version"].as_u64(), Some(SCHEMA_VERSION as u64));
        assert_eq!(disk["output"], "both");
        assert_eq!(
            disk["record"]["vertical_too"], true,
            "the legacy field is kept for older builds"
        );
        // Idempotent: the second load is a plain read and writes nothing.
        let migrated = std::fs::read_to_string(&path).unwrap();
        let again = Settings::load_or_default(&path);
        assert!(again.migration.is_none());
        assert_eq!(again.output, OutputMode::Both);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), migrated);
        no_temp_file(&path);
    }

    /// v1 -> v2, direction two: everything else was a landscape primary. A vertical canvas without
    /// the companion is not `Vertical` (the primary was not vertical), and a vertical *destination*
    /// is not the primary either — it stays a destination.
    #[test]
    fn every_other_v1_profile_becomes_landscape() {
        for (tag, text) in [
            (
                "v1-vertical-canvas",
                r#"{"schema_version":1,"video":{"vertical":[1080,1920]}}"#,
            ),
            (
                "v1-vertical-destination",
                r#"{"schema_version":1,"video":{"vertical":[1080,1920]},"record":{"vertical_too":false},"destinations":[{"name":"TikTok LIVE","canvas":"Vertical"}]}"#,
            ),
        ] {
            let path = profile(tag, text);
            let s = Settings::load_or_default(&path);
            assert_eq!(s.output, OutputMode::Landscape, "{tag}");
            assert_eq!(s.output_sessions(), 1, "{tag}");
            let migration = s.migration.as_ref().expect("migrated to v2");
            assert_eq!(migration.changed, vec![("output", "landscape")], "{tag}");
            let note = s.migration_note().expect("the one-time note");
            assert!(note.contains("records as landscape"), "{tag}: {note}");
            assert_eq!(on_disk(&path)["output"], "landscape", "{tag}");
        }
    }

    /// A profile already at v2 is read exactly as written, in every mode, and never rewritten.
    #[test]
    fn a_current_profile_keeps_the_mode_it_states() {
        for mode in ["landscape", "vertical", "both"] {
            let text = format!(
                r#"{{"schema_version":{SCHEMA_VERSION},"output":"{mode}","video":{{"vertical":[1080,1920]}}}}"#
            );
            let path = profile(&format!("current-{mode}"), &text);
            let s = Settings::load_or_default(&path);
            assert_eq!(
                s.output,
                serde_json::from_str::<OutputMode>(&format!("\"{mode}\"")).unwrap()
            );
            assert!(
                s.migration.is_none(),
                "{mode}: a current profile is not migrated"
            );
            assert_eq!(
                std::fs::read_to_string(&path).unwrap(),
                text,
                "{mode}: a current profile is not rewritten"
            );
        }
    }
}

#[cfg(test)]
mod preset_tests {
    use super::*;

    /// The family rule: a preset is a name its own encoder knows; another family's preset is
    /// corrected to the default, a listed or empty one is kept, an unknown encoder is left alone.
    #[test]
    fn a_preset_belongs_to_an_encoder_family() {
        assert_eq!(preset_correction("h264_nvenc", "p5"), None);
        assert_eq!(preset_correction("h264_nvenc", "veryfast"), Some("p5"));
        assert_eq!(preset_correction("hevc_nvenc", "p7"), None);
        assert_eq!(preset_correction("libx264", "veryfast"), None);
        assert_eq!(preset_correction("libx264", "p5"), Some("veryfast"));
        assert_eq!(
            preset_correction("libx265", "veryfast"),
            None,
            "libx265 lists veryfast even though its default is fast"
        );
        assert_eq!(preset_correction("libx265", "ultrafast"), None);
        assert_eq!(preset_correction("h264_qsv", "medium"), None);
        assert_eq!(preset_correction("h264_amf", "veryfast"), Some("quality"));
        assert_eq!(preset_correction("av1_amf", "high_quality"), None);
        assert_eq!(
            preset_correction("h264_d3d12va", "p5"),
            Some(""),
            "an encoder with no presets at all"
        );
        assert_eq!(
            preset_correction("h264_nvenc", ""),
            None,
            "empty means the encoder's default, which every encoder accepts"
        );
        assert_eq!(
            preset_correction("some_new_encoder", "p5"),
            None,
            "an encoder this build does not know is left alone"
        );
    }

    #[test]
    fn every_family_is_coherent() {
        let mut seen: Vec<&str> = Vec::new();
        for family in PRESET_FAMILIES {
            assert!(!family.encoders.is_empty(), "a family with no encoders");
            assert!(
                family.presets.contains(&family.default)
                    || (family.presets.is_empty() && family.default.is_empty()),
                "the default must be one of the presets: {:?}",
                family.encoders
            );
            for encoder in family.encoders {
                assert!(!seen.contains(encoder), "{encoder} is listed twice");
                seen.push(encoder);
            }
        }
    }
}

#[cfg(test)]
mod defaults_tests {
    use super::*;

    /// The profile a **new user** gets, reviewed by hand. Every literal in `Default` is in here,
    /// so a field that drifts from the intended first-run profile fails this test instead of
    /// shipping silently: edit the fixture only together with the docs that justify it.
    const NEW_USER: &str = include_str!("../tests/fixtures/new-user.json");
    /// The same profile on a machine with NVIDIA's encoder (the one hardware-gated pair differs).
    const NEW_USER_NVENC: &str = include_str!("../tests/fixtures/new-user-nvenc.json");

    fn nvenc() -> HardwareFacts {
        HardwareFacts {
            nvenc: true,
            adapter: "GPU: NVIDIA GeForce RTX 4070 Ti SUPER (Dx12)".into(),
            vendor: GpuVendor::Nvidia,
        }
    }

    /// The fixture with the one machine-dependent field (the recording folder) put back, so the
    /// golden test runs on any PC.
    fn golden(text: &str) -> Settings {
        let mut s: Settings = serde_json::from_str(text).expect("the fixture parses");
        assert!(
            s.record.folder.as_os_str().is_empty(),
            "the fixture keeps a placeholder folder"
        );
        s.record.folder = Settings::default().record.folder;
        s
    }

    fn paths(v: &serde_json::Value, prefix: &str, out: &mut Vec<String>) {
        match v {
            serde_json::Value::Object(map) => {
                for (k, child) in map {
                    let key = if prefix.is_empty() {
                        k.clone()
                    } else {
                        format!("{prefix}.{k}")
                    };
                    paths(child, &key, out);
                }
            }
            _ => out.push(prefix.to_string()),
        }
    }

    #[test]
    fn a_new_profile_is_the_reviewed_golden_profile() {
        assert_eq!(Settings::default(), golden(NEW_USER));
        // And the fixture names every field the type has: a field added later without updating the
        // reviewed profile fails here rather than being silently defaulted for new users.
        let mut want = Vec::new();
        let mut have = Vec::new();
        paths(
            &serde_json::to_value(Settings::default()).unwrap(),
            "",
            &mut want,
        );
        paths(&serde_json::from_str(NEW_USER).unwrap(), "", &mut have);
        want.sort();
        have.sort();
        assert_eq!(have, want, "the golden profile lists every settings field");
    }

    #[test]
    fn the_recommended_profile_for_nvidia_is_the_reviewed_one() {
        let recommended = Settings::recommended(&nvenc());
        assert_eq!(recommended, golden(NEW_USER_NVENC));
        // It differs from the portable profile in the hardware-gated fields and nowhere else.
        let (a, b) = (Settings::default(), recommended);
        assert_eq!(a.stream.encoder.encoder, "libx264");
        assert_eq!(b.stream.encoder.encoder, "h264_nvenc");
        assert_eq!(b.stream.encoder.preset, "p5");
        let mut portable = serde_json::to_value(a).unwrap();
        let mut nvidia = serde_json::to_value(b).unwrap();
        for (doc, encoder, preset) in [
            (&mut portable, "libx264", "veryfast"),
            (&mut nvidia, "h264_nvenc", "p5"),
        ] {
            for output in ["stream", "record"] {
                assert_eq!(doc[output]["encoder"]["encoder"], encoder);
                assert_eq!(doc[output]["encoder"]["preset"], preset);
            }
        }
        let (mut pa, mut pb) = (Vec::new(), Vec::new());
        paths(
            &serde_json::to_value(Settings::default()).unwrap(),
            "",
            &mut pa,
        );
        paths(
            &serde_json::to_value(Settings::recommended(&nvenc())).unwrap(),
            "",
            &mut pb,
        );
        assert_eq!(pa, pb, "the same fields, hardware values only");
    }

    #[test]
    fn unknown_facts_recommend_the_portable_profile() {
        assert_eq!(
            Settings::recommended(&HardwareFacts::unknown()),
            Settings::default(),
            "a caller that has not probed gets today's profile, never a guess"
        );
    }

    #[test]
    fn the_encoder_pair_is_the_one_the_evidence_names() {
        assert_eq!(Settings::encoder_for(true), ("h264_nvenc", "p5"));
        assert_eq!(Settings::encoder_for(false), ("libx264", "veryfast"));
        let s = Settings::recommended(&nvenc());
        for e in [&s.stream.encoder, &s.record.encoder] {
            assert_eq!(
                (e.encoder.as_str(), e.preset.as_str()),
                ("h264_nvenc", "p5")
            );
            // Everything the encoder pair does not own is untouched.
            assert_eq!(e.keyframe_interval_secs, 2);
            assert_eq!(e.b_frames, 2);
        }
        assert_eq!(s.stream.encoder.rate_control, RateControl::Cbr);
        assert_eq!(s.record.encoder.rate_control, RateControl::Quality);
        assert!(s.video.zero_copy_encoding && s.video.gpu_preview);
        assert_eq!(s.ui.preview_max_fps, 30);
    }

    #[test]
    fn restore_recommended_leaves_a_chosen_encoder_alone() {
        let mut s = Settings::default();
        // A value the user chose (a different encoder) is never touched.
        s.stream.encoder.encoder = "hevc_nvenc".into();
        s.stream.encoder.preset = "p7".into();
        assert_eq!(
            s.restore_recommended(&nvenc()),
            vec!["record.encoder"],
            "only the untouched output moves"
        );
        assert_eq!(s.stream.encoder.encoder, "hevc_nvenc");
        assert_eq!(s.record.encoder.encoder, "h264_nvenc");
        // A preset of their own keeps the pair: the two are set together.
        let mut s = Settings::default();
        s.record.encoder.preset = "medium".into();
        assert_eq!(s.restore_recommended(&nvenc()), vec!["stream.encoder"]);
        assert_eq!(s.record.encoder.preset, "medium");
        // Nothing to do on the portable profile, and nothing to do when already recommended.
        assert!(Settings::default()
            .restore_recommended(&HardwareFacts::unknown())
            .is_empty());
        assert!(Settings::recommended(&nvenc())
            .restore_recommended(&nvenc())
            .is_empty());
    }

    #[test]
    fn the_first_run_sheet_is_for_new_profiles_only_and_only_once() {
        let fresh = Settings::default();
        assert!(
            fresh.wants_onboarding(false),
            "a new profile gets the sheet"
        );
        assert!(
            !fresh.wants_onboarding(true),
            "an existing profile never sees the sheet"
        );
        let mut done = fresh.clone();
        done.ui.onboarding_done = true;
        assert!(
            !done.wants_onboarding(false),
            "finished or skipped: never again"
        );
    }

    #[test]
    fn the_vendor_comes_from_the_adapter_name() {
        assert_eq!(
            HardwareFacts::vendor_of("GPU: NVIDIA GeForce RTX 4070 Ti SUPER (Dx12)"),
            GpuVendor::Nvidia
        );
        assert_eq!(
            HardwareFacts::vendor_of("GPU: AMD Radeon RX 7900 XTX (Dx12)"),
            GpuVendor::Amd
        );
        assert_eq!(
            HardwareFacts::vendor_of("GPU: Intel(R) Arc(TM) A770 Graphics (Dx12)"),
            GpuVendor::Intel
        );
        assert_eq!(
            HardwareFacts::vendor_of("GPU: Microsoft Basic Render Driver (Dx12)"),
            GpuVendor::Microsoft
        );
        assert_eq!(HardwareFacts::vendor_of("CPU"), GpuVendor::Unknown);
        assert_eq!(HardwareFacts::vendor_of(""), GpuVendor::Unknown);
        assert_eq!(
            HardwareFacts::vendor_of("GPU: Apple M2 (Vulkan)"),
            GpuVendor::Other
        );
    }

    #[test]
    fn a_profile_file_has_to_exist_to_count_as_an_existing_user() {
        let dir = std::env::temp_dir().join(format!("ferrous-profile-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("Default.json");
        assert!(!profile_exists(&path));
        std::fs::write(&path, "{}").unwrap();
        assert!(profile_exists(&path));
        let _ = std::fs::remove_dir_all(&dir);
    }
}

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

    /// The two GPU defaults (levers B and D in `GPU-BUDGET.md`): asserted so a later default
    /// cannot quietly drift back.
    #[test]
    fn the_preview_runs_at_thirty_and_gpu_priority_is_off_by_default() {
        let s = Settings::default();
        assert_eq!(
            s.ui.preview_max_fps, 30,
            "the preview composes at 30 fps by default; the canvas/output keeps its own rate"
        );
        assert!(
            !s.video.gpu_priority,
            "GPU scheduling priority is off by default: the app shares the GPU with the game it captures"
        );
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

#[cfg(test)]
mod output_mode_tests {
    use super::*;

    fn video(vertical: Option<(u32, u32)>) -> VideoSettings {
        VideoSettings {
            base_width: 1920,
            base_height: 1080,
            output_width: 1920,
            output_height: 1080,
            vertical,
            ..VideoSettings::default()
        }
    }

    /// The mode -> primary canvas mapping, the same answer the engine uses for a stream and for a
    /// recording (`ferrous_engine`'s `primary_plan` reads [`OutputMode::primary_canvas`]).
    #[test]
    fn the_primary_canvas_comes_from_the_mode() {
        let v = video(Some((1080, 1920)));
        assert_eq!(OutputMode::Landscape.primary_canvas(&v), Some((1920, 1080)));
        assert_eq!(OutputMode::Both.primary_canvas(&v), Some((1920, 1080)));
        assert_eq!(OutputMode::Vertical.primary_canvas(&v), Some((1080, 1920)));
        // Vertical without a vertical canvas has no primary: the engine refuses the start with the
        // destination path's message.
        assert_eq!(OutputMode::Vertical.primary_canvas(&video(None)), None);
    }

    /// `1 / 1 / 2`: the number the UI can show before a start.
    #[test]
    fn the_session_count_is_one_one_two() {
        assert_eq!(OutputMode::Landscape.sessions(), 1);
        assert_eq!(OutputMode::Vertical.sessions(), 1);
        assert_eq!(OutputMode::Both.sessions(), 2);
        let mut s = Settings::default();
        assert_eq!(s.output_sessions(), 1);
        s.output = OutputMode::Both;
        assert_eq!(s.output_sessions(), 2);
    }

    /// The companion file is a `Both` thing only: `Vertical`'s primary is the vertical file already.
    #[test]
    fn only_both_writes_a_vertical_companion() {
        assert!(!OutputMode::Landscape.writes_vertical_companion());
        assert!(!OutputMode::Vertical.writes_vertical_companion());
        assert!(OutputMode::Both.writes_vertical_companion());
    }

    /// `Vertical` decides the destination canvas (there is no landscape primary); the other modes
    /// keep the destination's declared choice, so a TikTok destination beside a landscape stream
    /// still works.
    #[test]
    fn the_mode_decides_a_destination_canvas_only_in_vertical() {
        assert_eq!(
            OutputMode::Vertical.destination_canvas(Canvas::Main),
            Canvas::Vertical
        );
        assert_eq!(
            OutputMode::Vertical.destination_canvas(Canvas::Vertical),
            Canvas::Vertical
        );
        assert_eq!(
            OutputMode::Landscape.destination_canvas(Canvas::Main),
            Canvas::Main
        );
        assert_eq!(
            OutputMode::Landscape.destination_canvas(Canvas::Vertical),
            Canvas::Vertical
        );
        assert_eq!(
            OutputMode::Both.destination_canvas(Canvas::Main),
            Canvas::Main
        );
    }

    /// Absent is landscape (an old profile loads before migration with the safe default); the three
    /// modes round-trip by name.
    #[test]
    fn the_mode_serialises_as_a_name_and_defaults_to_landscape() {
        let s: Settings = serde_json::from_str("{}").unwrap();
        assert_eq!(s.output, OutputMode::Landscape);
        for (text, want) in [
            ("landscape", OutputMode::Landscape),
            ("vertical", OutputMode::Vertical),
            ("both", OutputMode::Both),
        ] {
            let s: Settings = serde_json::from_str(&format!(r#"{{"output":"{text}"}}"#)).unwrap();
            assert_eq!(s.output, want);
            assert_eq!(
                serde_json::to_value(want).unwrap(),
                serde_json::Value::from(text)
            );
        }
    }

    #[test]
    fn a_recording_never_uses_a_pair_that_cannot_be_saved() {
        let mut s = Settings::default();
        s.record.same_as_stream = false;
        for encoder in ["h264_nvenc", "hevc_nvenc", "av1_nvenc", "libsvtav1"] {
            s.record.encoder.encoder = encoder.into();
            for format in RecordingFormat::ALL {
                for codec in AudioCodec::ALL {
                    (s.record.format, s.record.audio_codec) = (format, codec);
                    let (f, c) = s.recording_container();
                    assert!(f.holds_video(encoder) && f.holds_audio(c));
                    if format.holds_video(encoder) && format.holds_audio(codec) {
                        assert_eq!((f, c), (format, codec), "a good pair is left alone");
                    }
                }
            }
        }
        s.record.encoder.encoder = "h264_nvenc".into();
        (s.record.format, s.record.audio_codec) = (RecordingFormat::Mov, AudioCodec::Flac);
        let lossless = (RecordingFormat::Mov, AudioCodec::Pcm);
        assert_eq!(s.recording_container(), lossless);
    }

    #[test]
    fn the_replay_buffer_never_uses_av1() {
        let mut s = Settings::default();
        s.record.same_as_stream = false;
        for (from, to) in [
            ("av1_nvenc", "hevc_nvenc"),
            ("av1_amf", "hevc_amf"),
            ("av1_qsv", "hevc_qsv"),
            ("libsvtav1", "libx264"),
            ("libaom-av1", "libx264"),
            ("h264_nvenc", "h264_nvenc"),
        ] {
            s.record.encoder.encoder = from.into();
            s.record.encoder.preset = "high_quality".into();
            let e = s.replay_encoder();
            assert_eq!(e.encoder, to);
            if from != to {
                assert_eq!(preset_correction(&e.encoder, &e.preset), None, "{to}");
            }
        }
    }
}
