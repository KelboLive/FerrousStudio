//! Input documents, source sizes, roles and the safe area.
//!
//! The scene is the engine's own [`ferrous_core::scene::Scene`]. Input is either a bare scene
//! object or an *envelope* around one:
//!
//! ```json
//! { "scene": { ... }, "main_canvas": [1920, 1080], "sizes": { "12": [1920, 1080] }, "mode": "fit" }
//! ```
//!
//! The envelope carries what a scene document cannot: the main canvas size (the engine passes it to
//! `Scene::vertical_layout` as `main`), the native size of sources whose size only the running
//! engine knows (`sizes`, keyed by item id), and the mode `plan` uses. All three are optional.
//! They are inputs to this crate only; nothing here is written into the scene.

use std::collections::BTreeMap;

use ferrous_core::scene::{Scene, SceneItem, SourceConfig};
use serde_json::Value;

pub const MAX_SCENE_BYTES: usize = 8 * 1024 * 1024;
pub const MIN_CANVAS: u32 = 144;
pub const MAX_CANVAS: u32 = 16384;
pub const MAX_ITEMS: usize = 10_000;
pub const MAIN_DEFAULT: (u32, u32) = (1920, 1080);

/// Share of the main canvas (each axis) from which a source counts as "frame-filling".
pub const FULL_FRAME: f64 = 0.9;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Fit,
    Fill,
    Stretch,
    Centre,
}

impl Mode {
    pub const ALL: [Mode; 4] = [Mode::Fit, Mode::Fill, Mode::Stretch, Mode::Centre];

    pub fn name(self) -> &'static str {
        match self {
            Mode::Fit => "fit",
            Mode::Fill => "fill",
            Mode::Stretch => "stretch",
            Mode::Centre => "centre",
        }
    }

    pub fn parse(s: &str) -> Option<Mode> {
        Self::ALL.into_iter().find(|m| m.name() == s)
    }
}

/// What a source is for, which decides how a frame-filling one is placed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    /// Webcam or capture card: a face. Kept out from under the platform chrome.
    Camera,
    /// Game, display, window, media or remote feed: the main picture.
    Capture,
    /// Image, colour, browser, text, test pattern: a graphic.
    Graphic,
    /// Nested scene, clone, plugin: placed with the plain scene mapping.
    Other,
    /// No picture (application audio): not placed.
    NoVideo,
}

impl Role {
    pub fn of(s: &SourceConfig) -> Role {
        match s {
            SourceConfig::VideoDevice { .. } => Role::Camera,
            SourceConfig::DisplayCapture { .. }
            | SourceConfig::DxgiDisplayCapture { .. }
            | SourceConfig::WindowCapture { .. }
            | SourceConfig::GameCapture { .. }
            | SourceConfig::Media { .. }
            | SourceConfig::LinkReceiver { .. } => Role::Capture,
            SourceConfig::Image { .. }
            | SourceConfig::Color { .. }
            | SourceConfig::TestPattern { .. }
            | SourceConfig::Browser { .. }
            | SourceConfig::Text { .. } => Role::Graphic,
            SourceConfig::ApplicationAudio { .. } => Role::NoVideo,
            _ => Role::Other,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Role::Camera => "camera",
            Role::Capture => "capture",
            Role::Graphic => "graphic",
            Role::Other => "other",
            Role::NoVideo => "no_video",
        }
    }
}

pub struct Input {
    pub scene: Scene,
    pub main: (u32, u32),
    pub sizes: BTreeMap<u64, (u32, u32)>,
    pub mode: Option<String>,
}

/// Splits a document into the scene value and the envelope's options.
pub fn split(doc: &Value) -> (&Value, Option<&serde_json::Map<String, Value>>) {
    match doc.as_object() {
        Some(o) if o.contains_key("scene") && !o.contains_key("items") => (&o["scene"], Some(o)),
        _ => (doc, None),
    }
}

fn pair(v: &Value) -> Option<(u32, u32)> {
    let a = v.as_array()?;
    if a.len() != 2 {
        return None;
    }
    Some((
        u32::try_from(a[0].as_u64()?).ok()?,
        u32::try_from(a[1].as_u64()?).ok()?,
    ))
}

/// Options from an envelope (lenient: bad entries are reported by validation, ignored here).
pub type Options = (
    Option<(u32, u32)>,
    BTreeMap<u64, (u32, u32)>,
    Option<String>,
);

pub fn options(env: Option<&serde_json::Map<String, Value>>) -> Options {
    let Some(o) = env else {
        return (None, BTreeMap::new(), None);
    };
    let main = o
        .get("main_canvas")
        .and_then(pair)
        .filter(|(w, h)| *w > 0 && *h > 0);
    let sizes = o
        .get("sizes")
        .and_then(Value::as_object)
        .map(|m| {
            m.iter()
                .filter_map(|(k, v)| {
                    Some((
                        k.parse::<u64>().ok()?,
                        pair(v).filter(|(w, h)| *w > 0 && *h > 0)?,
                    ))
                })
                .collect()
        })
        .unwrap_or_default();
    let mode = o.get("mode").and_then(Value::as_str).map(str::to_string);
    (main, sizes, mode)
}

/// Parses a document into the engine's scene type. The error names why it does not load.
pub fn parse(text: &str) -> Result<Input, String> {
    let doc: Value = serde_json::from_str(text).map_err(|e| format!("not JSON: {e}"))?;
    let (scene_v, env) = split(&doc);
    let scene: Scene = serde_json::from_value(scene_v.clone())
        .map_err(|e| format!("does not load as a scene: {e}"))?;
    if scene.items.len() > MAX_ITEMS || scene.vertical.len() > MAX_ITEMS {
        return Err(format!("more than {MAX_ITEMS} items or placements"));
    }
    let (main, sizes, mode) = options(env);
    Ok(Input {
        scene,
        main: main.unwrap_or(MAIN_DEFAULT),
        sizes,
        mode,
    })
}

/// How a size was learned.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Basis {
    /// Given in the envelope's `sizes`.
    Given,
    /// Read from the source's own settings (colour, test pattern, browser, camera resolution).
    Config,
    /// Assumed to be the main canvas (a capture of unknown size) or 1920x1080 (a camera with no
    /// resolution set).
    Assumed,
}

impl Basis {
    pub fn name(self) -> &'static str {
        match self {
            Basis::Given => "given",
            Basis::Config => "config",
            Basis::Assumed => "assumed",
        }
    }
}

/// The source's native size in pixels, if it can be known without the running engine.
pub fn source_size(item: &SceneItem, input: &Input) -> Option<((u32, u32), Basis)> {
    if let Some(s) = input.sizes.get(&item.id) {
        return Some((*s, Basis::Given));
    }
    match &item.source {
        SourceConfig::Color { width, height, .. }
        | SourceConfig::TestPattern { width, height }
        | SourceConfig::Browser { width, height, .. }
            if *width > 0 && *height > 0 =>
        {
            Some(((*width, *height), Basis::Config))
        }
        SourceConfig::VideoDevice {
            resolution: Some([w, h]),
            ..
        } if *w > 0 && *h > 0 => Some(((*w, *h), Basis::Config)),
        SourceConfig::VideoDevice { .. } => Some((MAIN_DEFAULT, Basis::Assumed)),
        SourceConfig::DisplayCapture { .. }
        | SourceConfig::DxgiDisplayCapture { .. }
        | SourceConfig::WindowCapture { .. }
        | SourceConfig::GameCapture { .. }
        | SourceConfig::Media { .. }
        | SourceConfig::LinkReceiver { .. } => Some((input.main, Basis::Assumed)),
        _ => None,
    }
}

/// Platform chrome that covers the top and bottom of a portrait canvas, in canvas pixels.
///
/// ADVISORY. Platforms differ and change their apps; the reference is 220 px at the top and 420 px
/// at the bottom of a 1080x1920 frame (the cautious end of the published 9:16 safe-zone
/// guidance), scaled with the canvas height. A canvas that is not tall (aspect under 1:1.6) has no
/// chrome.
pub fn safe_area(w: u32, h: u32) -> (u32, u32) {
    if (h as f64) >= 1.6 * (w as f64) {
        (
            (h as f64 * 220.0 / 1920.0).round() as u32,
            (h as f64 * 420.0 / 1920.0).round() as u32,
        )
    } else {
        (0, 0)
    }
}

pub fn canvas_ok(w: u32, h: u32) -> bool {
    (MIN_CANVAS..=MAX_CANVAS).contains(&w) && (MIN_CANVAS..=MAX_CANVAS).contains(&h)
}

pub fn round3(v: f64) -> f32 {
    ((v * 1000.0).round() / 1000.0) as f32
}

pub fn round6(v: f64) -> f32 {
    ((v * 1_000_000.0).round() / 1_000_000.0) as f32
}
