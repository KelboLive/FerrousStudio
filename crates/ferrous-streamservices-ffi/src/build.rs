//! Builds the server/key/encoder triple the settings types accept.

use serde_json::{json, Value};

use crate::catalog::{
    find, CapKind, Protocol, Service, ENCODER_MAX_KBPS, ENCODER_MIN_KBPS, KEYFRAME_MAX_SECS,
    KEYFRAME_MIN_SECS,
};
use crate::error::*;
use crate::ladder::{in_range, tiers, TIERS};
use crate::url;
use crate::validate::{validate, Issue};

pub(crate) struct Built {
    pub json: Value,
}

fn warn(code: &'static str, message: String) -> Value {
    json!({ "code": code, "message": message })
}

/// Scales `(w, h)` down, keeping the aspect ratio and even sizes, until it fits the service's
/// largest picture in either orientation. Returns `None` when it already fits.
fn fit_resolution(svc: &Service, w: u32, h: u32) -> Option<(u32, u32)> {
    if svc.max_long_side == 0 {
        return None;
    }
    let (long, short) = (w.max(h), w.min(h));
    let s = (f64::from(svc.max_long_side) / f64::from(long))
        .min(f64::from(svc.max_short_side) / f64::from(short))
        .min(1.0);
    if s >= 1.0 {
        return None;
    }
    let even = |v: u32| (((f64::from(v) * s).round() as u32) & !1).max(2);
    Some((even(w), even(h)))
}

pub(crate) fn build(
    service_id: &str,
    key: &str,
    server_override: Option<&str>,
    width: u32,
    height: u32,
    fps: u32,
    quality: &str,
) -> Result<Built, (FerrousStreamCode, String)> {
    let Some(svc) = find(service_id) else {
        return Err((
            FERROUS_STREAM_E_UNKNOWN_SERVICE,
            format!("unknown service \"{service_id}\""),
        ));
    };
    if svc.protocol == Protocol::Managed {
        return Err((
            FERROUS_STREAM_E_MANAGED,
            format!(
                "{} is a managed hand-off: it has no manual server or key. Route to the TikTok dock (ferrous-tiktok-ffi).",
                svc.label
            ),
        ));
    }
    in_range(width, height, fps).map_err(|m| (FERROUS_STREAM_E_INVALID, m))?;
    let tier_index = TIERS
        .iter()
        .position(|t| t.0.eq_ignore_ascii_case(quality.trim()))
        .ok_or_else(|| {
            (
                FERROUS_STREAM_E_INVALID,
                format!("quality must be low, standard or high (got \"{quality}\")"),
            )
        })?;

    let server = match server_override.map(str::trim).filter(|s| !s.is_empty()) {
        Some(s) => s.to_string(),
        None if !svc.default_server.is_empty() => svc.default_server.to_string(),
        None => {
            return Err((
                FERROUS_STREAM_E_NEEDS_SERVER,
                format!(
                    "{} has no default ingest: pass the server URL as server_override.",
                    svc.label
                ),
            ))
        }
    };

    let report = validate(svc.id, &server, key);
    if let Some(first) = report.errors.first() {
        return Err((
            FERROUS_STREAM_E_VALIDATION,
            format!("{}: {} ({})", first.path, first.message, first.code),
        ));
    }
    let mut warnings: Vec<Value> = report
        .warnings
        .iter()
        .map(|i: &Issue| warn(i.code, i.message.clone()))
        .collect();

    // The protocol follows the server that will really be used.
    let parsed = url::parse(&server).map_err(|_| {
        (
            FERROUS_STREAM_E_VALIDATION,
            "server: not a URL (server_scheme)".to_string(),
        )
    })?;
    let protocol = match parsed.scheme.as_str() {
        "rtmps" => Protocol::Rtmps,
        "srt" => Protocol::Srt,
        "http" | "https" => Protocol::Whip,
        _ => Protocol::Rtmp,
    };

    // Resolution / frame rate: clamp to what the service documents, and say so.
    let (mut w, mut h) = (width, height);
    if let Some((nw, nh)) = fit_resolution(svc, w, h) {
        warnings.push(warn(
            "resolution_clamped",
            format!(
                "{} accepts at most {}x{} ({} output was {w}x{h}); the output size was reduced to {nw}x{nh}.",
                svc.label, svc.max_long_side, svc.max_short_side, "requested"
            ),
        ));
        (w, h) = (nw, nh);
    }
    let mut out_fps = fps;
    if svc.max_fps > 0 && fps > svc.max_fps {
        warnings.push(warn(
            "fps_clamped",
            format!(
                "{} accepts at most {} fps; the frame rate was lowered from {fps}.",
                svc.label, svc.max_fps
            ),
        ));
        out_fps = svc.max_fps;
    }

    // Bitrate: the ladder tier, never above the service cap.
    let ladder = tiers(w, h, out_fps);
    let wanted = ladder[tier_index];
    let cap = svc.max_bitrate_kbps.min(ENCODER_MAX_KBPS);
    let mut bitrate = wanted;
    if wanted > cap {
        bitrate = cap;
        let kind = match svc.cap_kind {
            CapKind::Documented => "the platform's documented maximum",
            CapKind::Advisory => {
                "an advisory ceiling (the platform recommends it but does not state a hard limit)"
            }
            CapKind::None => "the encoder limit",
        };
        let mut msg = format!(
            "{w}x{h} at {out_fps} fps on the {} tier wants about {wanted} kbps; {} is capped at {cap} kbps, {kind}. The bitrate was clamped to {cap}.",
            TIERS[tier_index].0, svc.label
        );
        if ladder[1] > cap {
            msg.push_str(" Even the standard tier is over the cap: consider a lower resolution or 30 fps for better quality.");
        }
        warnings.push(warn(
            if svc.cap_kind == CapKind::Documented {
                "bitrate_clamped"
            } else {
                "bitrate_clamped_advisory"
            },
            msg,
        ));
    }
    let bitrate = bitrate.clamp(ENCODER_MIN_KBPS, ENCODER_MAX_KBPS);
    let keyframe = svc
        .keyframe_secs
        .clamp(KEYFRAME_MIN_SECS, KEYFRAME_MAX_SECS);

    let settings_name = if svc.id == "youtube" && protocol == Protocol::Rtmp {
        "YouTube (RTMP)"
    } else {
        svc.settings_name
    };

    Ok(Built {
        json: json!({
            "schema": "ferrous.streamservices.build/1",
            "service": svc.id,
            "server": server,
            "key": key,
            "protocol": protocol.as_str(),
            "video": { "width": w, "height": h, "fps": out_fps },
            "encoder": {
                "rate_control": "Cbr",
                "bitrate_kbps": bitrate,
                "keyframe_secs": keyframe,
                "keyframe_interval_secs": keyframe,
            },
            "quality": TIERS[tier_index].0,
            "cap": { "max_bitrate_kbps": cap, "kind": svc.cap_kind.as_str() },
            // Drops straight into ferrous_core::settings::StreamSettings; fields it does not name
            // (encoder name, preset, audio bitrate...) are left to the user's own settings.
            "settings": {
                "service": settings_name,
                "server": server,
                "key": key,
                "encoder": {
                    "rate_control": "Cbr",
                    "bitrate_kbps": bitrate,
                    "keyframe_interval_secs": keyframe,
                },
            },
            "warnings": warnings,
        }),
    })
}
