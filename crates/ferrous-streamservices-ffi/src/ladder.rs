//! The bitrate ladder.
//!
//! The base figure is `ferrous_encode::autoconfig`'s own `ideal_kbps` (that function is private, so
//! the formula is repeated here and a test pins it against `autoconfig::recommend`):
//!
//! ```text
//! ideal = round( 4000 * (width * height) / (1920 * 1080) * (1.5 if fps > 30 else 1.0) )
//! ```
//!
//! The three tiers scale it, round to the nearest 50 kbps and clamp to the encoder-settings range:
//! `low = 0.6x`, `standard = 1.0x`, `high = 1.4x`. Every step is monotone, so the ladder never
//! decreases with more pixels or a higher frame rate.

use serde_json::{json, Value};

use crate::catalog::{ENCODER_MAX_KBPS, ENCODER_MIN_KBPS};

pub(crate) const MIN_SIDE: u32 = 16;
pub(crate) const MAX_SIDE: u32 = 16384;
pub(crate) const MIN_FPS: u32 = 1;
pub(crate) const MAX_FPS: u32 = 240;

pub(crate) const TIERS: [(&str, &str, f64); 3] = [
    ("low", "Low", 0.6),
    ("standard", "Standard", 1.0),
    ("high", "High", 1.4),
];

/// Same arithmetic, in the same precision, as `ferrous_encode::autoconfig::ideal_kbps`.
pub(crate) fn ideal_kbps(w: u32, h: u32, fps: u32) -> u32 {
    let px = (w * h) as f32 / (1920.0 * 1080.0);
    let motion = if fps > 30 { 1.5 } else { 1.0 };
    (4000.0 * px * motion).round() as u32
}

pub(crate) fn in_range(w: u32, h: u32, fps: u32) -> Result<(), String> {
    if !(MIN_SIDE..=MAX_SIDE).contains(&w) || !(MIN_SIDE..=MAX_SIDE).contains(&h) {
        return Err(format!(
            "width and height must be {MIN_SIDE}..={MAX_SIDE} (got {w}x{h})"
        ));
    }
    if !(MIN_FPS..=MAX_FPS).contains(&fps) {
        return Err(format!("fps must be {MIN_FPS}..={MAX_FPS} (got {fps})"));
    }
    Ok(())
}

/// The kbps for one tier multiplier, rounded to 50 and kept in the encoder range.
pub(crate) fn tier_kbps(ideal: u32, multiplier: f64) -> u32 {
    let v = (f64::from(ideal) * multiplier / 50.0).round() * 50.0;
    (v as u32).clamp(ENCODER_MIN_KBPS, ENCODER_MAX_KBPS)
}

pub(crate) fn tiers(w: u32, h: u32, fps: u32) -> [u32; 3] {
    let ideal = ideal_kbps(w, h, fps);
    [
        tier_kbps(ideal, TIERS[0].2),
        tier_kbps(ideal, TIERS[1].2),
        tier_kbps(ideal, TIERS[2].2),
    ]
}

pub(crate) fn ladder_json(w: u32, h: u32, fps: u32) -> Value {
    let ideal = ideal_kbps(w, h, fps);
    let t = tiers(w, h, fps);
    json!({
        "schema": "ferrous.streamservices.ladder/1",
        "width": w,
        "height": h,
        "fps": fps,
        "ideal_kbps": ideal,
        "formula": "ideal = round(4000 * (w*h)/(1920*1080) * (1.5 if fps > 30 else 1.0)); tier = clamp(round(ideal * multiplier / 50) * 50, 100, 500000)",
        "units": { "bitrate": "kbps", "keyframe": "seconds" },
        "range": {
            "min_kbps": ENCODER_MIN_KBPS,
            "max_kbps": ENCODER_MAX_KBPS,
        },
        "recommended": "standard",
        "tiers": TIERS.iter().zip(t).map(|((id, label, mult), kbps)| json!({
            "id": id, "label": label, "multiplier": mult, "bitrate_kbps": kbps,
        })).collect::<Vec<_>>(),
    })
}
