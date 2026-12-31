//! Every video encoder Ferrous knows how to drive, with the knobs each exposes.

/// Video codec an encoder produces.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Codec {
    H264,
    Hevc,
    Av1,
}

impl Codec {
    /// Display name for the codec.
    pub fn label(self) -> &'static str {
        match self {
            Codec::H264 => "H.264",
            Codec::Hevc => "HEVC",
            Codec::Av1 => "AV1",
        }
    }
}

/// Who implements the encoder, or which hardware family it uses.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Vendor {
    Software,
    Nvidia,
    Intel,
    Amd,
    MediaFoundation,
    /// Direct3D 12 Video encode: any GPU whose driver supports it.
    D3d12,
    /// Vulkan Video encode: any GPU whose driver supports it.
    Vulkan,
}

impl Vendor {
    /// Display name for the vendor.
    pub fn label(self) -> &'static str {
        match self {
            Vendor::Software => "Software (CPU)",
            Vendor::Nvidia => "NVIDIA NVENC",
            Vendor::Intel => "Intel Quick Sync",
            Vendor::Amd => "AMD AMF",
            Vendor::MediaFoundation => "Windows Media Foundation",
            Vendor::D3d12 => "DirectX 12 Video",
            Vendor::Vulkan => "Vulkan Video",
        }
    }
    /// Whether this vendor runs on hardware (anything but the software encoder).
    pub fn is_hardware(self) -> bool {
        !matches!(self, Vendor::Software)
    }
}

/// Static description of one FFmpeg encoder and the presets it exposes.
#[derive(Clone, Debug)]
pub struct EncoderInfo {
    /// FFmpeg encoder name.
    pub name: &'static str,
    pub codec: Codec,
    pub vendor: Vendor,
    pub presets: &'static [&'static str],
    pub default_preset: &'static str,
}

impl EncoderInfo {
    /// Human-readable name: vendor, codec and FFmpeg encoder name.
    pub fn display_name(&self) -> String {
        format!(
            "{} {} ({})",
            self.vendor.label(),
            self.codec.label(),
            self.name
        )
    }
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
const NONE: &[&str] = &[];

macro_rules! enc {
    ($name:literal, $codec:ident, $vendor:ident, $presets:expr, $default:literal) => {
        EncoderInfo {
            name: $name,
            codec: Codec::$codec,
            vendor: Vendor::$vendor,
            presets: $presets,
            default_preset: $default,
        }
    };
}

/// Ordered roughly by how most people should choose: hardware first.
pub static ENCODERS: &[EncoderInfo] = &[
    enc!("h264_nvenc", H264, Nvidia, NVENC_PRESETS, "p5"),
    enc!("hevc_nvenc", Hevc, Nvidia, NVENC_PRESETS, "p5"),
    enc!("av1_nvenc", Av1, Nvidia, NVENC_PRESETS, "p5"),
    enc!("h264_amf", H264, Amd, AMF_PRESETS, "quality"),
    enc!("hevc_amf", Hevc, Amd, AMF_PRESETS, "quality"),
    enc!("av1_amf", Av1, Amd, AMF_AV1_PRESETS, "quality"),
    enc!("h264_qsv", H264, Intel, QSV_PRESETS, "medium"),
    enc!("hevc_qsv", Hevc, Intel, QSV_PRESETS, "medium"),
    enc!("av1_qsv", Av1, Intel, QSV_PRESETS, "medium"),
    enc!("h264_d3d12va", H264, D3d12, NONE, ""),
    enc!("hevc_d3d12va", Hevc, D3d12, NONE, ""),
    enc!("av1_d3d12va", Av1, D3d12, NONE, ""),
    enc!("h264_vulkan", H264, Vulkan, NONE, ""),
    enc!("hevc_vulkan", Hevc, Vulkan, NONE, ""),
    enc!("av1_vulkan", Av1, Vulkan, NONE, ""),
    enc!("h264_mf", H264, MediaFoundation, NONE, ""),
    enc!("hevc_mf", Hevc, MediaFoundation, NONE, ""),
    enc!("libx264", H264, Software, X26X_PRESETS, "veryfast"),
    enc!("libx265", Hevc, Software, X26X_PRESETS, "fast"),
    enc!("libsvtav1", Av1, Software, SVT_PRESETS, "8"),
    enc!("libaom-av1", Av1, Software, AOM_PRESETS, "6"),
];

/// Looks up a catalog encoder by its FFmpeg name.
pub fn find(name: &str) -> Option<&'static EncoderInfo> {
    ENCODERS.iter().find(|e| e.name == name)
}

/// The encoder's preset as a number for the in-process NVENC path, resolved the same way the FFmpeg
/// path resolves it (E11).
///
/// * empty: the catalog's `default_preset` for this encoder, which is what `args.rs` passes as
///   `-preset` (so "encoder default" means one value on both paths);
/// * `p1`..`p7`: that number;
/// * anything else (a preset name for another vendor, or a typo from a hand-edited settings file):
///   `None`. The caller must then decline the in-process path rather than silently substitute a
///   preset the user did not choose — FFmpeg will report the unknown name.
pub fn preset_number(encoder: &str, preset: &str) -> Option<u8> {
    let preset = preset.trim();
    let resolved = if preset.is_empty() {
        find(encoder).map(|e| e.default_preset)?
    } else {
        preset
    };
    resolved
        .strip_prefix(['p', 'P'])
        .and_then(|p| p.parse::<u8>().ok())
        .filter(|p| (1..=7).contains(p))
}

#[cfg(test)]
mod tests {
    use super::preset_number;

    /// E11: the in-process path must resolve a preset exactly as the FFmpeg path does, and must not
    /// substitute one the user did not choose.
    #[test]
    fn the_in_process_preset_resolves_like_the_ffmpeg_one() {
        // Empty means the catalog's default, which is what `args.rs` passes as `-preset`.
        assert_eq!(preset_number("h264_nvenc", ""), Some(5));
        assert_eq!(preset_number("hevc_nvenc", ""), Some(5));
        assert_eq!(preset_number("h264_nvenc", "p1"), Some(1));
        assert_eq!(preset_number("h264_nvenc", "p7"), Some(7));
        assert_eq!(preset_number("h264_nvenc", " P5 "), Some(5));
        // Out of range, another vendor's name, or a typo: no substitution.
        assert_eq!(preset_number("h264_nvenc", "p0"), None);
        assert_eq!(preset_number("h264_nvenc", "p8"), None);
        assert_eq!(preset_number("h264_nvenc", "quality"), None);
        assert_eq!(preset_number("h264_nvenc", "medium"), None);
        // An encoder with no numeric preset never takes the NVENC in-process path.
        assert_eq!(preset_number("libx264", ""), None);
    }
}
