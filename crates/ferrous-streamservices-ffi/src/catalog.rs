//! The service catalog: what the Setup wizard offers and what the caps are.
//!
//! Every number here is either a figure a platform publishes ([`CapKind::Documented`]) or a
//! deliberately conservative advisory value ([`CapKind::Advisory`]) that only ever *clamps our own
//! recommendation* and produces a warning. Nothing in this crate rejects a user's setting because
//! of an advisory cap. The README lists the source of each number.

use serde_json::{json, Value};

pub(crate) const SCHEMA: &str = "ferrous.streamservices/1";

/// Encoder-settings range, mirrored from `ferrous_core::settings` sanitisation (bitrate
/// 100..=500_000 kbps). A test pins these against the real clamp.
pub(crate) const ENCODER_MIN_KBPS: u32 = 100;
pub(crate) const ENCODER_MAX_KBPS: u32 = 500_000;
/// Keyframe interval range (seconds), mirrored the same way.
pub(crate) const KEYFRAME_MIN_SECS: u32 = 1;
pub(crate) const KEYFRAME_MAX_SECS: u32 = 20;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Protocol {
    Rtmp,
    Rtmps,
    Srt,
    Whip,
    Managed,
}

impl Protocol {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Protocol::Rtmp => "rtmp",
            Protocol::Rtmps => "rtmps",
            Protocol::Srt => "srt",
            Protocol::Whip => "whip",
            Protocol::Managed => "managed",
        }
    }
}

/// How firm a cap is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CapKind {
    /// The platform publishes this as a maximum.
    Documented,
    /// A published *recommendation* or a figure from a partner/third-party document, not a stated
    /// platform limit. Used only to clamp our own recommendation, with a warning.
    Advisory,
    /// No platform limit: the encoder-settings maximum applies.
    None,
}

impl CapKind {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            CapKind::Documented => "documented",
            CapKind::Advisory => "advisory",
            CapKind::None => "none",
        }
    }
}

pub(crate) struct Service {
    pub id: &'static str,
    pub label: &'static str,
    /// The name `ferrous_core::settings::StreamSettings::service` carries.
    pub settings_name: &'static str,
    pub protocol: Protocol,
    /// Default ingest host; empty = issued per channel/session or chosen by the user.
    pub ingest_host: &'static str,
    /// Default server URL; empty = none (see `build`).
    pub default_server: &'static str,
    pub ingest_url_template: &'static str,
    /// Hosts (suffix match) that belong to this service.
    pub host_suffixes: &'static [&'static str],
    /// RTMPS is mandatory (an `rtmp://` server is a validation error).
    pub rtmps_required: bool,
    /// Human description of the usual key shape (shown in the UI; matched loosely, warning only).
    pub key_hint: &'static str,
    /// Short description of the pattern a key usually has (documentation, not a regex).
    pub key_looks_like: &'static str,
    pub key_min_len: usize,
    pub key_max_len: usize,
    pub max_bitrate_kbps: u32,
    pub cap_kind: CapKind,
    /// Largest picture in either orientation (long side, short side); 0 = no documented limit.
    pub max_long_side: u32,
    pub max_short_side: u32,
    /// Highest frame rate; 0 = no documented limit.
    pub max_fps: u32,
    pub keyframe_secs: u32,
    pub supports_hevc: bool,
    pub supports_av1: bool,
    pub notes: &'static str,
}

pub(crate) const SERVICES: &[Service] = &[
    Service {
        id: "twitch",
        label: "Twitch",
        settings_name: "Twitch",
        protocol: Protocol::Rtmps,
        ingest_host: "ingest.global-contribute.live-video.net",
        default_server: "rtmps://ingest.global-contribute.live-video.net:443/app",
        ingest_url_template: "rtmps://{host}:443/app/{key}",
        host_suffixes: &["live-video.net", "twitch.tv"],
        rtmps_required: false,
        key_hint: "Starts with live_ (from the Twitch Creator Dashboard).",
        key_looks_like: "live_<digits>_<letters and digits>",
        key_min_len: 8,
        key_max_len: 128,
        max_bitrate_kbps: 6000,
        cap_kind: CapKind::Advisory,
        max_long_side: 1920,
        max_short_side: 1080,
        max_fps: 60,
        keyframe_secs: 2,
        supports_hevc: false,
        supports_av1: false,
        notes: "Twitch's broadcasting guidelines recommend up to 6000 kbps H.264 CBR with 2 s keyframes for 1080p60; the ingest tolerates more, so this is advisory. HEVC/AV1 exist only through Twitch Enhanced Broadcasting, which this RTMPS path does not use. The default host is Twitch's global ingest; the nearest ingest from Twitch's ingest list can be pasted as a server override. rtmp:// on the same host works but RTMPS is preferred.",
    },
    Service {
        id: "youtube",
        label: "YouTube",
        settings_name: "YouTube (RTMPS)",
        protocol: Protocol::Rtmps,
        ingest_host: "a.rtmps.youtube.com",
        default_server: "rtmps://a.rtmps.youtube.com:443/live2",
        ingest_url_template: "rtmps://{host}:443/live2/{key}",
        host_suffixes: &["youtube.com"],
        rtmps_required: false,
        key_hint: "Four-character groups joined by dashes (from YouTube Studio > Go Live > Stream).",
        key_looks_like: "xxxx-xxxx-xxxx-xxxx-xxxx",
        key_min_len: 8,
        key_max_len: 64,
        max_bitrate_kbps: 50_000,
        cap_kind: CapKind::Advisory,
        max_long_side: 0,
        max_short_side: 0,
        max_fps: 60,
        keyframe_secs: 2,
        supports_hevc: true,
        supports_av1: true,
        notes: "YouTube publishes recommended ranges, not a maximum: its largest recommended H.264 figure is 50 Mbps (2160p60), used here as an advisory ceiling. Up to 60 fps; keyframes recommended every 2 s and never over 4 s; H.264, H.265 and AV1 are accepted; RTMPS is recommended and uses port 443. YouTube chooses the ingest from the stream key's Live Control Room settings.",
    },
    Service {
        id: "kick",
        label: "Kick",
        settings_name: "Kick",
        protocol: Protocol::Rtmps,
        ingest_host: "",
        default_server: "",
        ingest_url_template: "rtmps://{channel-host}.global-contribute.live-video.net:443/app/{key}",
        host_suffixes: &["live-video.net", "kick.com"],
        rtmps_required: false,
        key_hint: "Copy both the server URL and the key from Kick Creator Dashboard > Channel > Stream URL and Key.",
        key_looks_like: "usually sk_<region>_<letters and digits>",
        key_min_len: 8,
        key_max_len: 256,
        max_bitrate_kbps: 8000,
        cap_kind: CapKind::Documented,
        max_long_side: 1920,
        max_short_side: 1080,
        max_fps: 60,
        keyframe_secs: 2,
        supports_hevc: false,
        supports_av1: false,
        notes: "Kick's help centre lists H.264 only, CBR only, 8000 kbps, 1920x1080 and 60 fps as the maximums. Kick issues a server URL per channel, so there is no default host: the wizard must pass the pasted server as the override. The key prefix is not documented by Kick, so the shape is only a hint.",
    },
    Service {
        id: "tiktok",
        label: "TikTok LIVE",
        settings_name: "TikTok LIVE",
        protocol: Protocol::Managed,
        ingest_host: "",
        default_server: "",
        ingest_url_template: "",
        host_suffixes: &[],
        rtmps_required: true,
        key_hint: "There is no key to type: Ferrous gets the server and key from the TikTok service each time you go live.",
        key_looks_like: "(none: issued per LIVE session)",
        key_min_len: 0,
        key_max_len: 0,
        max_bitrate_kbps: 10_000,
        cap_kind: CapKind::Advisory,
        max_long_side: 1920,
        max_short_side: 1080,
        max_fps: 60,
        keyframe_secs: 2,
        supports_hevc: false,
        supports_av1: false,
        notes: "Managed hand-off: the app uses the TikTok service's RTMPS hand-off (ferrous-tiktok-ffi, ft_tiktok_take_start_result) and must not ask for a key. The server and key are issued per LIVE session and applied as a custom RTMP destination; the wizard routes to the TikTok dock. TikTok's own limits are not published in a form we can cite; the caps are the figures Streamlabs documents for TikTok LIVE (10 Mbps video, 1080p60) and are advisory. Codec support beyond H.264 is not documented, so it is reported as unsupported.",
    },
    Service {
        id: "facebook",
        label: "Facebook Live",
        settings_name: "Facebook Live",
        protocol: Protocol::Rtmps,
        ingest_host: "live-api-s.facebook.com",
        default_server: "rtmps://live-api-s.facebook.com:443/rtmp",
        ingest_url_template: "rtmps://{host}:443/rtmp/{key}",
        host_suffixes: &["facebook.com", "fbcdn.net"],
        rtmps_required: true,
        key_hint: "Starts with FB- (from Facebook Live Producer); it can be one-time, so copy a fresh one each time.",
        key_looks_like: "FB-<digits>-<digits>-<letters and digits>",
        key_min_len: 8,
        key_max_len: 512,
        max_bitrate_kbps: 9000,
        cap_kind: CapKind::Documented,
        max_long_side: 1920,
        max_short_side: 1080,
        max_fps: 60,
        keyframe_secs: 2,
        supports_hevc: false,
        supports_av1: false,
        notes: "Facebook's Live Video API reference requires RTMPS, H.264 (Level 4.2 for 1080p60), at most 1920x1080 at 30 or 60 fps, keyframes every 2 s (4 s maximum) and lists a maximum video bitrate of 9000 kbps. Keys from Live Producer may carry a query string, which is kept.",
    },
    Service {
        id: "custom",
        label: "Custom",
        settings_name: "Custom",
        protocol: Protocol::Rtmp,
        ingest_host: "",
        default_server: "",
        ingest_url_template: "{scheme}://{host}[:{port}]/{app}/{key}",
        host_suffixes: &[],
        rtmps_required: false,
        key_hint: "Whatever your server or relay gives you.",
        key_looks_like: "any non-empty text without spaces",
        key_min_len: 1,
        key_max_len: 1024,
        max_bitrate_kbps: 500_000,
        cap_kind: CapKind::None,
        max_long_side: 0,
        max_short_side: 0,
        max_fps: 0,
        keyframe_secs: 2,
        supports_hevc: true,
        supports_av1: true,
        notes: "Any URL: rtmp://, rtmps://, srt:// or a WHIP https:// endpoint. The protocol comes from the scheme of the server you give. No platform caps apply (the encoder-settings maximum does), and HEVC/AV1 support depends on your server. For srt:// and WHIP the key may be empty.",
    },
];

pub(crate) fn find(id: &str) -> Option<&'static Service> {
    SERVICES.iter().find(|s| s.id == id)
}

pub(crate) fn catalog_json() -> Value {
    json!({ "schema": SCHEMA, "services": services_json() })
}

fn services_json() -> Value {
    Value::Array(
        SERVICES
            .iter()
            .map(|s| {
                json!({
                    "id": s.id,
                    "label": s.label,
                    "protocol": s.protocol.as_str(),
                    "ingest_host": s.ingest_host,
                    "ingest_url_template": s.ingest_url_template,
                    "key_hint": s.key_hint,
                    "key_looks_like": s.key_looks_like,
                    "key_max_len": s.key_max_len,
                    "max_bitrate_kbps": s.max_bitrate_kbps,
                    "supports_hevc": s.supports_hevc,
                    "supports_av1": s.supports_av1,
                    "notes": s.notes,
                    // Extras beyond the required fields:
                    "settings_name": s.settings_name,
                    "default_server": s.default_server,
                    "managed": s.protocol == Protocol::Managed,
                    "needs_server": s.default_server.is_empty() && s.protocol != Protocol::Managed,
                    "rtmps_required": s.rtmps_required,
                    "key_min_len": s.key_min_len,
                    "cap_kind": s.cap_kind.as_str(),
                    "max_long_side": s.max_long_side,
                    "max_short_side": s.max_short_side,
                    "max_fps": s.max_fps,
                    "keyframe_secs": s.keyframe_secs,
                    "host_suffixes": s.host_suffixes,
                })
            })
            .collect(),
    )
}
