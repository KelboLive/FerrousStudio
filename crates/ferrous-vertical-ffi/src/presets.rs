//! Canvas presets.

use serde_json::{json, Value};

use crate::model::{safe_area, MAX_CANVAS, MIN_CANVAS};

const SOURCE: &str = "ADVISORY. Platforms change their apps and publish different numbers (for a \
1080x1920 frame, guidance found for TikTok is about 108 px top and 320 px bottom, for Instagram and \
Facebook Reels about 220 px and 420 px, for YouTube Shorts about 120 px and 300 px). These insets use \
the cautious end, 220 px top and 420 px bottom at 1080x1920, scaled with the canvas height, so \
a face placed inside them is clear of all three. Always preview the final upload.";

fn preset(id: &str, label: &str, w: u32, h: u32, note: &str) -> Value {
    let (top, bottom) = safe_area(w, h);
    json!({
        "id": id, "label": label, "width": w, "height": h,
        "aspect": format!("{}:{}", w / gcd(w, h), h / gcd(w, h)),
        "safe_area": { "top": top, "bottom": bottom },
        "note": note,
    })
}

fn gcd(a: u32, b: u32) -> u32 {
    if b == 0 {
        a.max(1)
    } else {
        gcd(b, a % b)
    }
}

pub fn presets() -> Value {
    json!({
        "schema": "ferrous.vertical.presets/1",
        "advisory": true,
        "safe_area_source": SOURCE,
        "safe_area_rule": "Insets apply to canvases at least 1.6 times as tall as wide (9:16 and taller); other shapes have none.",
        "limits": { "min": MIN_CANVAS, "max": MAX_CANVAS },
        "presets": [
            preset("9x16-1080", "9:16 (1080 x 1920)", 1080, 1920, "TikTok, Reels, Shorts: the standard portrait canvas."),
            preset("9x16-720", "9:16 (720 x 1280)", 720, 1280, "Lighter on the encoder and the upload."),
            preset("1x1-1080", "1:1 (1080 x 1080)", 1080, 1080, "Square feed posts."),
            preset("4x5-1080", "4:5 (1080 x 1350)", 1080, 1350, "Portrait feed posts."),
            {
                "id": "portrait-custom", "label": "Portrait (custom)", "width": 1080, "height": 1920,
                "aspect": "9:16", "custom": true,
                "constraints": { "min": MIN_CANVAS, "max": MAX_CANVAS, "orientation": "portrait", "even": true },
                "safe_area": { "top": safe_area(1080, 1920).0, "bottom": safe_area(1080, 1920).1 },
                "note": "Starting values; the editor lets the user change them. Use the safe-area rule for the size chosen.",
            },
        ],
    })
}
