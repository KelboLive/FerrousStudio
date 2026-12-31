//! Scene: the collection of sources, their transforms, and how they're organized.
//!
//! This file defines the scene graph (what sources exist, how they're arranged),
//! scene collections (groups of sources), and scene operations (add, remove,
//! transform). Agents working on scene editing or source management should
//! read this first.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::source_id::{DisplayId, WindowId};

/// What a scene item shows. Each variant maps to a source implementation in
/// `ferrous-capture`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SourceConfig {
    /// Capture a whole monitor via Windows Graphics Capture.
    DisplayCapture {
        /// Legacy positional address: the index in the capture crate's monitor enumeration.
        /// Written at pick time beside `display_id`; a document without `display_id` resolves by it.
        monitor_index: usize,
        /// Stable identity of the display picked for this source. When present it is the only
        /// address used: a miss is an error, never a fall-through to `monitor_index` (see
        /// `docs/archive/DESIGN-STABLE-SOURCE-IDS.md`).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        display_id: Option<DisplayId>,
        capture_cursor: bool,
        /// Most pictures a second to capture; 0 = automatic (a little above the canvas rate).
        #[serde(default)]
        max_fps: u32,
    },
    /// Capture a whole monitor with DXGI Desktop Duplication instead of Windows Graphics Capture.
    /// Prototype alternative to [`SourceConfig::DisplayCapture`].
    DxgiDisplayCapture {
        monitor_index: usize,
        /// Stable identity, as [`SourceConfig::DisplayCapture::display_id`].
        #[serde(default, skip_serializing_if = "Option::is_none")]
        display_id: Option<DisplayId>,
        /// Accepted for parity; the prototype does not compose the cursor (Desktop Duplication
        /// leaves it out of the desktop surface).
        capture_cursor: bool,
        /// Most pictures a second to acquire; 0 = automatic (60 Hz, capped at 60 Hz).
        #[serde(default)]
        max_fps: u32,
    },
    /// Capture a single window (matched by a substring of its title).
    WindowCapture {
        /// Legacy address: a substring of the window title, first match in z-order.
        title_contains: String,
        /// Stable identity of the window picked for this source. When present it is the only
        /// address used: a miss is an error, never a fall-through to `title_contains`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        window_id: Option<WindowId>,
        capture_cursor: bool,
        /// Most pictures a second to capture; 0 = automatic (a little above the canvas rate).
        #[serde(default)]
        max_fps: u32,
    },
    /// Follows a game: the full-screen (or borderless) app in front, or the
    /// named program (`"game.exe"`; empty = detect automatically). Uses the
    /// same low-overhead Windows capture as the other sources, with no code
    /// injected into the game, so anti-cheat leaves it alone.
    GameCapture {
        program: String,
        capture_cursor: bool,
        /// Also capture the audio of the game being captured (its process and the programs it
        /// started), into this source's own mixer channel.
        #[serde(default)]
        capture_audio: bool,
        /// Most pictures a second to capture; 0 = automatic (a little above the canvas rate).
        #[serde(default)]
        max_fps: u32,
    },
    /// A still image from disk (PNG, JPEG, BMP, GIF, WebP).
    Image { path: PathBuf },
    /// A solid color rectangle.
    Color {
        bgra: [u8; 4],
        width: u32,
        height: u32,
    },
    /// Animated bars, handy for testing outputs without capture permissions.
    TestPattern { width: u32, height: u32 },
    /// Webcam or capture card (DirectShow on Windows).
    VideoDevice {
        /// Legacy address: the device's friendly name. Written at pick time beside `device_path`.
        device: String,
        /// Stable address: Media Foundation's symbolic link for the device instance. When present
        /// it is the only address used: a miss is an error, never a fall-through to `device`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        device_path: Option<String>,
        #[serde(default)]
        resolution: Option<[u32; 2]>,
        #[serde(default)]
        fps: Option<u32>,
        /// Optional DirectShow audio device captured alongside (e.g. a capture card's audio).
        #[serde(default)]
        audio_device: Option<String>,
    },
    /// Text, optionally read from a file (re-read every second, for
    /// now-playing info, counters and the like).
    Text {
        text: String,
        #[serde(default)]
        from_file: Option<PathBuf>,
        /// Font file path or a font file name in the system fonts folder. Empty = default.
        #[serde(default)]
        font: String,
        size: f32,
        bgra: [u8; 4],
        /// Outline colour and width in pixels (0 = none).
        #[serde(default)]
        outline: ([u8; 4], u32),
        /// Background colour (alpha 0 = transparent).
        #[serde(default)]
        background: [u8; 4],
        #[serde(default)]
        align: TextAlign,
        /// Wrap long lines at this width (0 = no wrapping).
        #[serde(default)]
        wrap_width: u32,
    },
    /// A live clock, countdown or stopwatch, rendered like text.
    Clock {
        mode: ClockMode,
        /// Countdown length in seconds (countdown mode only).
        #[serde(default)]
        duration_secs: u64,
        /// 24-hour display (clock mode only).
        #[serde(default = "yes")]
        use_24h: bool,
        /// Font file path or a font file name in the system fonts folder. Empty = default.
        #[serde(default)]
        font: String,
        size: f32,
        bgra: [u8; 4],
        /// Outline colour and width in pixels (0 = none).
        #[serde(default)]
        outline: ([u8; 4], u32),
        /// Background colour (alpha 0 = transparent).
        #[serde(default)]
        background: [u8; 4],
        #[serde(default)]
        align: TextAlign,
        /// Wrap long lines at this width (0 = no wrapping).
        #[serde(default)]
        wrap_width: u32,
    },
    /// Another scene used as a source (nested scene).
    Scene { name: String },
    /// Shows another item's live picture without capturing it again. The
    /// clone has its own placement, crop and filters; `source` is the
    /// original item's id.
    Clone { source: u64 },
    /// A flat container of items: the items whose `SceneItem::parent` is this item's id. It draws
    /// nothing itself; its position and **uniform** scale move its members as a block, its
    /// `visible` flag hides them (each keeps its own flag), and its `audio_volume`/`audio_muted`
    /// multiply into theirs. Written only by schema version 2 (see [`crate::groups`]).
    Group,
    /// A web page (overlays, alerts, chat widgets) rendered by Chromium/Edge.
    Browser {
        url: String,
        /// The page's viewport (layout) size.
        width: u32,
        height: u32,
        #[serde(default)]
        fps: u32,
        /// CSS injected into the page, e.g. to hide backgrounds.
        #[serde(default)]
        css: String,
        /// Capture the page at the size the item is shown at instead of its full viewport.
        /// The page still lays out at `width`x`height` (so it looks the same); only the captured
        /// picture is smaller, which is what makes a large page shown small cheap to decode.
        /// Off by default, so existing sources keep their exact behaviour.
        #[serde(default)]
        auto_size: bool,
        /// Render the page in an in-process WebView2 host and hand the picture over as a GPU
        /// texture (no browser process, no CPU decode). Off by default: the CDP path stays the
        /// default until the B6 measurement passes, and the host falls back to CDP on its own when
        /// the session can't host a webview.
        #[serde(default)]
        gpu_path: bool,
    },
    /// Video/audio received from another Ferrous over Ferrous Link.
    /// `sender` is a discovered sender's name or a `host:port` address.
    LinkReceiver {
        sender: String,
        #[serde(default)]
        pin: String,
    },
    /// A source provided by a plugin DLL. `settings` is a JSON object.
    Plugin {
        plugin: String,
        #[serde(default)]
        settings: String,
    },
    /// A source from an OBS plugin, run on the real libobs in a helper
    /// process. `type_id` is OBS's source id; `settings` its JSON settings.
    ObsPlugin {
        type_id: String,
        #[serde(default)]
        name: String,
        #[serde(default)]
        settings: String,
    },
    /// Audio from one application (WASAPI process loopback, Windows 10 2004+).
    ApplicationAudio { process: String },
    /// A video/audio file or network URL (HLS, RTMP, SRT…), decoded by FFmpeg.
    Media {
        input: String,
        looping: bool,
        #[serde(default = "yes")]
        hw_decode: bool,
    },
}

fn yes() -> bool {
    true
}

impl SourceConfig {
    /// A short display name for the source kind, for the UI.
    pub fn kind_label(&self) -> &'static str {
        match self {
            SourceConfig::DisplayCapture { .. } => "Display Capture",
            SourceConfig::DxgiDisplayCapture { .. } => "Display Capture (DXGI)",
            SourceConfig::WindowCapture { .. } => "Window Capture",
            SourceConfig::GameCapture { .. } => "Game Capture",
            SourceConfig::Image { .. } => "Image",
            SourceConfig::Color { .. } => "Color",
            SourceConfig::TestPattern { .. } => "Test Pattern",
            SourceConfig::VideoDevice { .. } => "Video Capture Device",
            SourceConfig::Media { .. } => "Media Source",
            SourceConfig::ApplicationAudio { .. } => "Application Audio",
            SourceConfig::Text { .. } => "Text",
            SourceConfig::Clock { .. } => "Clock",
            SourceConfig::Scene { .. } => "Scene",
            SourceConfig::Clone { .. } => "Source Clone",
            SourceConfig::Group => "Group",
            SourceConfig::Browser { .. } => "Browser",
            SourceConfig::Plugin { .. } => "Plugin Source",
            SourceConfig::ObsPlugin { .. } => "OBS Plugin Source",
            SourceConfig::LinkReceiver { .. } => "Ferrous Link",
        }
    }
}

/// Smallest side an auto-sized browser capture shrinks to: below this the saving is noise, and
/// tiny alerts would turn to mush.
pub const BROWSER_CAPTURE_MIN: u32 = 64;
/// Largest side an auto-sized browser capture will ask for (the same ceiling as the manual size).
pub const BROWSER_CAPTURE_MAX: (u32, u32) = (3840, 2160);
/// Auto-sizing captures this many pixels per shown pixel. Capturing exactly the shown size is
/// cheaper still, but at 1:1 a page's fine text and sub-pixel edges land slightly differently from
/// the full-size capture downscaled by the compositor (36.8-43.4 dB PSNR in our probe, content
/// dependent, below the 45 dB gate); two samples per shown pixel clears the gate (51.6 dB) and
/// still costs a quarter of a full-size capture at quarter size.
pub const BROWSER_CAPTURE_SUPERSAMPLE: f32 = 2.0;

/// Capture size for a browser page with a `native` viewport shown at `scale`.
///
/// Auto-sizing only ever shrinks the capture: a page shown at its own size or larger keeps
/// capturing its full viewport, so its pixels are never upscaled. It captures
/// [`BROWSER_CAPTURE_SUPERSAMPLE`] samples per shown pixel so text and UI edges keep their detail
/// after the compositor's downscale. The result is rounded up to even (the compositor and 4:2:0
/// encoders want even sizes), floored at [`BROWSER_CAPTURE_MIN`] and capped at the page's own size
/// / [`BROWSER_CAPTURE_MAX`].
pub fn browser_capture_size(native: (u32, u32), scale: (f32, f32)) -> (u32, u32) {
    let even_up = |v: f32| -> u32 { (v.max(0.0).ceil() as u32).saturating_add(1) & !1 };
    let axis = |n: u32, s: f32, max: u32| -> u32 {
        // The page's own (even) size is the ceiling: asking for more would only upscale.
        // (A 2 px floor keeps evenness usable for degenerate sub-2 px natives.)
        let cap = (n & !1).max(2).min(max);
        let wanted = n as f32 * s.max(0.0) * BROWSER_CAPTURE_SUPERSAMPLE;
        even_up(wanted).max(BROWSER_CAPTURE_MIN.min(cap)).min(cap)
    };
    (
        axis(native.0, scale.0, BROWSER_CAPTURE_MAX.0),
        axis(native.1, scale.1, BROWSER_CAPTURE_MAX.1),
    )
}

/// What a clock source shows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ClockMode {
    /// The current local time.
    #[default]
    Clock,
    /// Counts down from `duration_secs`, then holds at zero.
    Countdown,
    /// Counts up from zero since the source was created.
    Stopwatch,
}

/// Horizontal alignment for a text source.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum TextAlign {
    #[default]
    Left,
    Center,
    Right,
}

/// What dragging a canvas handle does (see [`Transform::drag_handle`]).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum HandleDrag {
    /// Resize. `free`: corners don't keep the aspect ratio (Shift held).
    Scale { free: bool },
    /// Crop the dragged sides (Alt held).
    Crop,
}

/// Placement of a source on the canvas, in canvas pixels.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Transform {
    pub x: f32,
    pub y: f32,
    pub scale_x: f32,
    pub scale_y: f32,
    /// Crop in source pixels: left, top, right, bottom.
    #[serde(default)]
    pub crop: [u32; 4],
    /// 0.0 to 1.0.
    #[serde(default = "one")]
    pub opacity: f32,
    /// Degrees clockwise, about the centre of the scaled, cropped box.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub rotation: f32,
    /// Mirrored left to right, inside its own box (before the rotation), as OBS's Flip Horizontal.
    #[serde(default, skip_serializing_if = "is_default")]
    pub flip_x: bool,
    /// Mirrored top to bottom, inside its own box.
    #[serde(default, skip_serializing_if = "is_default")]
    pub flip_y: bool,
    /// How the source is resampled when scaled (OBS's Scale Filtering).
    #[serde(default, skip_serializing_if = "is_default")]
    pub scale_filter: ScaleFilter,
    /// How the source mixes with what's under it (OBS's Blending Mode).
    #[serde(default, skip_serializing_if = "is_default")]
    pub blend: BlendMode,
}

fn is_default<T: Default + PartialEq>(v: &T) -> bool {
    *v == T::default()
}

/// Resampling used when a source is drawn at another size.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ScaleFilter {
    /// Bilinear, averaging over the footprint when shrunk (sharp, no shimmer).
    #[default]
    Auto,
    /// Nearest pixel: blocky, for pixel art.
    Point,
    /// One bilinear tap: soft, may shimmer when shrunk a lot.
    Bilinear,
    /// Sharper than bilinear when enlarging.
    Bicubic,
    /// Sharpest when enlarging; can ring around hard edges.
    Lanczos,
    /// Averages the source pixels each output pixel covers.
    Area,
}

impl ScaleFilter {
    /// Every scale filter, in UI order.
    pub const ALL: [ScaleFilter; 6] = [
        Self::Auto,
        Self::Point,
        Self::Bilinear,
        Self::Bicubic,
        Self::Lanczos,
        Self::Area,
    ];

    /// A short display name for the scale filter, for the UI.
    pub fn label(self) -> &'static str {
        match self {
            Self::Auto => "Default",
            Self::Point => "Point",
            Self::Bilinear => "Bilinear",
            Self::Bicubic => "Bicubic",
            Self::Lanczos => "Lanczos",
            Self::Area => "Area",
        }
    }

    /// OBS's `scale_filter` name.
    pub fn from_obs(name: &str) -> Self {
        match name {
            "point" => Self::Point,
            "bilinear" => Self::Bilinear,
            "bicubic" => Self::Bicubic,
            "lanczos" => Self::Lanczos,
            "area" => Self::Area,
            _ => Self::Auto,
        }
    }
}

/// How a source's colours combine with the picture under it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BlendMode {
    #[default]
    Normal,
    Additive,
    Subtract,
    Screen,
    Multiply,
    Lighten,
    Darken,
}

impl BlendMode {
    /// Every blend mode, in UI order.
    pub const ALL: [BlendMode; 7] = [
        Self::Normal,
        Self::Additive,
        Self::Subtract,
        Self::Screen,
        Self::Multiply,
        Self::Lighten,
        Self::Darken,
    ];

    /// A short display name for the blend mode, for the UI.
    pub fn label(self) -> &'static str {
        match self {
            Self::Normal => "Normal",
            Self::Additive => "Additive",
            Self::Subtract => "Subtract",
            Self::Screen => "Screen",
            Self::Multiply => "Multiply",
            Self::Lighten => "Lighten",
            Self::Darken => "Darken",
        }
    }

    /// OBS's `blend_type` name.
    pub fn from_obs(name: &str) -> Self {
        match name {
            "additive" => Self::Additive,
            "subtract" => Self::Subtract,
            "screen" => Self::Screen,
            "multiply" => Self::Multiply,
            "lighten" => Self::Lighten,
            "darken" => Self::Darken,
            _ => Self::Normal,
        }
    }
}

fn is_zero(v: &f32) -> bool {
    *v == 0.0
}

fn one() -> f32 {
    1.0
}

/// One axis of [`Transform::scaled`]. The only rounding in the mapping: keep a thousandth of a
/// pixel so repeated resizes (a preview toggling) do not accumulate f32 noise, while projectors
/// and stinger layouts stay sub-pixel accurate.
fn scale_axis(v: f32, to: u32, from: u32) -> f32 {
    if from == 0 {
        return v;
    }
    let scaled = v * to as f32 / from as f32;
    (scaled * 1000.0).round() / 1000.0
}

impl Default for Transform {
    fn default() -> Self {
        Self {
            x: 0.0,
            y: 0.0,
            scale_x: 1.0,
            scale_y: 1.0,
            crop: [0; 4],
            opacity: 1.0,
            rotation: 0.0,
            flip_x: false,
            flip_y: false,
            scale_filter: ScaleFilter::Auto,
            blend: BlendMode::Normal,
        }
    }
}

fn sanitize_transform(t: &mut Transform) {
    if !t.x.is_finite() {
        t.x = 0.0;
    }
    if !t.y.is_finite() {
        t.y = 0.0;
    }
    if !t.scale_x.is_finite() || t.scale_x <= 0.0 {
        t.scale_x = 1.0;
    }
    if !t.scale_y.is_finite() || t.scale_y <= 0.0 {
        t.scale_y = 1.0;
    }
    if !t.opacity.is_finite() {
        t.opacity = 1.0;
    }
    t.opacity = t.opacity.clamp(0.0, 1.0);
    if !t.rotation.is_finite() {
        t.rotation = 0.0;
    }
}

impl Transform {
    /// Size of the source on the canvas once cropped and scaled.
    pub fn output_size(&self, src_w: u32, src_h: u32) -> (f32, f32) {
        let w = src_w.saturating_sub(self.crop[0].saturating_add(self.crop[2])) as f32;
        let h = src_h.saturating_sub(self.crop[1].saturating_add(self.crop[3])) as f32;
        (w * self.scale_x, h * self.scale_y)
    }

    /// Whether the box is rotated by anything but a whole number of turns.
    pub fn is_rotated(&self) -> bool {
        self.rotation.rem_euclid(360.0).abs() > 1e-4
            && (self.rotation.rem_euclid(360.0) - 360.0).abs() > 1e-4
    }

    /// Rotation as (cos, sin), clockwise in canvas (y-down) coordinates.
    pub fn rotation_cs(&self) -> (f32, f32) {
        let r = self.rotation.to_radians();
        (r.cos(), r.sin())
    }

    /// Centre of the box on the canvas.
    pub fn center(&self, src_w: u32, src_h: u32) -> (f32, f32) {
        let (w, h) = self.output_size(src_w, src_h);
        (self.x + w / 2.0, self.y + h / 2.0)
    }

    /// The four corners on the canvas (top-left, top-right, bottom-right,
    /// bottom-left of the unrotated box), after rotation.
    pub fn corners(&self, src_w: u32, src_h: u32) -> [(f32, f32); 4] {
        let (w, h) = self.output_size(src_w, src_h);
        let (cx, cy) = (self.x + w / 2.0, self.y + h / 2.0);
        let (c, s) = self.rotation_cs();
        [
            (-w / 2.0, -h / 2.0),
            (w / 2.0, -h / 2.0),
            (w / 2.0, h / 2.0),
            (-w / 2.0, h / 2.0),
        ]
        .map(|(lx, ly)| (cx + lx * c - ly * s, cy + lx * s + ly * c))
    }

    /// Canvas position of a point given in the box's own frame, as a
    /// fraction of its size: (0,0) top-left … (1,1) bottom-right.
    pub fn point(&self, src_w: u32, src_h: u32, fx: f32, fy: f32) -> (f32, f32) {
        let (w, h) = self.output_size(src_w, src_h);
        let (cx, cy) = (self.x + w / 2.0, self.y + h / 2.0);
        let (c, s) = self.rotation_cs();
        let (lx, ly) = ((fx - 0.5) * w, (fy - 0.5) * h);
        (cx + lx * c - ly * s, cy + lx * s + ly * c)
    }

    /// Dragging one of the box's eight handles, OBS-style. `handle` is the
    /// handle's place in the box's frame (each coordinate 0, 0.5 or 1;
    /// (1,1) is the bottom-right corner) and `delta` the pointer movement
    /// in canvas pixels. The opposite handle stays where it is on the canvas.
    ///
    /// - `HandleDrag::Scale`: every handle resizes keeping the item's shape
    ///   (its current width-to-height ratio, even if it was stretched
    ///   earlier); with `free` (Shift) corners and edges stretch freely.
    /// - `HandleDrag::Crop` (Alt): the dragged sides are cropped (or
    ///   uncropped) instead, with the picture itself staying in place.
    pub fn drag_handle(
        &self,
        src_w: u32,
        src_h: u32,
        handle: (f32, f32),
        delta: (f32, f32),
        how: HandleDrag,
    ) -> Transform {
        let mut t = *self;
        let (w, h) = self.output_size(src_w, src_h);
        if w <= 0.0 || h <= 0.0 {
            return t;
        }
        let (c, s) = self.rotation_cs();
        // Pointer movement in the box's own (unrotated) axes.
        let (dx, dy) = (delta.0 * c + delta.1 * s, -delta.0 * s + delta.1 * c);
        // How each side moves: +1 for the right/bottom side, -1 for left/top.
        let sx = if handle.0 >= 0.99 {
            1.0
        } else if handle.0 <= 0.01 {
            -1.0
        } else {
            0.0
        };
        let sy = if handle.1 >= 0.99 {
            1.0
        } else if handle.1 <= 0.01 {
            -1.0
        } else {
            0.0
        };
        let anchor_f = (1.0 - handle.0, 1.0 - handle.1);
        let anchor = self.point(src_w, src_h, anchor_f.0, anchor_f.1);
        match how {
            HandleDrag::Scale { free } => {
                let mut fx = if sx != 0.0 {
                    ((w + sx * dx) / w).max(0.02)
                } else {
                    1.0
                };
                let mut fy = if sy != 0.0 {
                    ((h + sy * dy) / h).max(0.02)
                } else {
                    1.0
                };
                if !free {
                    // Follow whichever axis moved more (an edge only has
                    // one) and scale both by it, so the shape is kept.
                    let f = if (fx - 1.0).abs() >= (fy - 1.0).abs() {
                        fx
                    } else {
                        fy
                    };
                    fx = f;
                    fy = f;
                }
                t.scale_x = self.scale_x * fx;
                t.scale_y = self.scale_y * fy;
            }
            HandleDrag::Crop => {
                let (cw, ch) = (
                    (dx / self.scale_x).round() as i64,
                    (dy / self.scale_y).round() as i64,
                );
                let [mut l, mut tp, mut r, mut b] = self.crop.map(i64::from);
                // Dragging a side inwards crops it; outwards gives pixels back.
                if sx < 0.0 {
                    l += cw
                } else if sx > 0.0 {
                    r -= cw
                }
                if sy < 0.0 {
                    tp += ch
                } else if sy > 0.0 {
                    b -= ch
                }
                let (sw, sh) = (src_w as i64, src_h as i64);
                l = l.clamp(0, sw - 1);
                r = r.clamp(0, sw - 1 - l);
                tp = tp.clamp(0, sh - 1);
                b = b.clamp(0, sh - 1 - tp);
                t.crop = [l as u32, tp as u32, r as u32, b as u32];
            }
        }
        // Put the anchor back where it was.
        let moved = t.point(src_w, src_h, anchor_f.0, anchor_f.1);
        t.x += anchor.0 - moved.0;
        t.y += anchor.1 - moved.1;
        t
    }

    /// Axis-aligned bounds of the rotated box: (x0, y0, x1, y1).
    pub fn bounds(&self, src_w: u32, src_h: u32) -> (f32, f32, f32, f32) {
        let k = self.corners(src_w, src_h);
        let xs = k.map(|p| p.0);
        let ys = k.map(|p| p.1);
        (
            xs.iter().cloned().fold(f32::INFINITY, f32::min),
            ys.iter().cloned().fold(f32::INFINITY, f32::min),
            xs.iter().cloned().fold(f32::NEG_INFINITY, f32::max),
            ys.iter().cloned().fold(f32::NEG_INFINITY, f32::max),
        )
    }

    /// Canvas point to the box's own unrotated coordinates (0,0 = its
    /// top-left, w,h = bottom-right).
    pub fn to_local(&self, src_w: u32, src_h: u32, px: f32, py: f32) -> (f32, f32) {
        let (w, h) = self.output_size(src_w, src_h);
        let (cx, cy) = (self.x + w / 2.0, self.y + h / 2.0);
        let (c, s) = self.rotation_cs();
        let (dx, dy) = (px - cx, py - cy);
        (dx * c + dy * s + w / 2.0, -dx * s + dy * c + h / 2.0)
    }

    /// Whether a canvas point lies on the (rotated) box.
    pub fn contains(&self, src_w: u32, src_h: u32, px: f32, py: f32) -> bool {
        let (w, h) = self.output_size(src_w, src_h);
        let (lx, ly) = self.to_local(src_w, src_h, px, py);
        lx >= 0.0 && ly >= 0.0 && lx <= w && ly <= h
    }

    /// The same placement expressed on a canvas of another size.
    ///
    /// Used when a canvas is composed below its logical (base) resolution: positions and scales
    /// shrink with the canvas, while the source rectangle (`crop`), angle and look (`opacity`,
    /// `blend`, `scale_filter`) stay attached to the source and do not change.
    pub fn scaled(&self, from: (u32, u32), to: (u32, u32)) -> Self {
        if from == to || from.0 == 0 || from.1 == 0 {
            return *self;
        }
        Self {
            x: scale_axis(self.x, to.0, from.0),
            y: scale_axis(self.y, to.1, from.1),
            scale_x: scale_axis(self.scale_x, to.0, from.0),
            scale_y: scale_axis(self.scale_y, to.1, from.1),
            ..*self
        }
    }

    /// Scale uniformly so a `src_w x src_h` source fits inside the canvas,
    /// centered (OBS's "Fit to screen").
    pub fn fit_to(src_w: u32, src_h: u32, canvas_w: u32, canvas_h: u32) -> Self {
        if src_w == 0 || src_h == 0 {
            return Self::default();
        }
        let s = (canvas_w as f32 / src_w as f32).min(canvas_h as f32 / src_h as f32);
        let w = src_w as f32 * s;
        let h = src_h as f32 * s;
        Self {
            x: (canvas_w as f32 - w) / 2.0,
            y: (canvas_h as f32 - h) / 2.0,
            scale_x: s,
            scale_y: s,
            ..Self::default()
        }
    }
}

/// One source placed on a scene's canvas, with its transform and filters.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SceneItem {
    /// Unique within the collection; sources are cached by id so two scenes
    /// can't accidentally share a capture session.
    pub id: u64,
    pub name: String,
    pub source: SourceConfig,
    pub visible: bool,
    #[serde(default)]
    pub locked: bool,
    /// Keep the source running while it isn't on screen (a hidden item, or
    /// one in a scene that isn't showing). Off, it stops after a short
    /// grace period and starts again when shown, like OBS's "shutdown
    /// source when not visible"; on, it never sleeps (a webcam that has to
    /// appear instantly, an overlay that keeps its state).
    #[serde(default)]
    pub keep_running: bool,
    pub transform: Transform,
    #[serde(default)]
    pub video_filters: crate::filters::VideoFilters,
    /// Applies to the source's own audio channel, if it has one.
    #[serde(default)]
    pub audio_filters: crate::filters::AudioFilters,
    /// Tracks (bit 0 = track 1) the source's audio is mixed into.
    #[serde(default = "track1")]
    pub audio_tracks: u32,
    /// 0 off, 1 monitor only, 2 monitor and output.
    #[serde(default)]
    pub audio_monitor: u8,
    /// Mixer fader (linear gain, 0 to 2) and mute for the source's audio.
    #[serde(default = "unity")]
    pub audio_volume: f32,
    #[serde(default)]
    pub audio_muted: bool,
    /// Stereo balance, -1.0 (left) .. 1.0 (right), 0.0 = centre. Applied by the mixer after the
    /// fader and before the meters/monitor/track sends; 0.0 is a true bypass. Never folded into
    /// `audio_volume` (see `docs/archive/DESIGN-AUDIO-PARITY.md`, slices 1-2).
    #[serde(default)]
    pub audio_balance: f32,
    /// Sync offset: holds the source's audio back this many milliseconds.
    #[serde(default)]
    pub audio_sync_ms: u32,
    /// Layout imported from OBS that needs the source's size to resolve.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending_layout: Option<PendingLayout>,
    /// Tint of the item's row in the Sources list (OBS's Set Color).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<[u8; 3]>,
    /// Animations when the item is shown or hidden (on stream too). `None` = cut.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub show_transition: Option<ItemTransition>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hide_transition: Option<ItemTransition>,
    /// The group this item is a member of: the id of a [`SourceConfig::Group`] item in the **same
    /// scene**, or `None` for a top-level item. Membership is this field only; `Scene::items` stays
    /// the flat draw list (see [`crate::groups`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<u64>,
    /// Sources-panel collapse state of a group row. Not used for drawing.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub collapsed: bool,
}

/// How a source appears or disappears when its visibility is switched.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ItemTransition {
    pub kind: ItemTransitionKind,
    /// Length in milliseconds.
    pub ms: u32,
}

/// How a single item animates in or out when its scene changes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ItemTransitionKind {
    Fade,
    /// Slides (and fades) in from, or out towards, a side.
    SlideLeft,
    SlideRight,
    SlideUp,
    SlideDown,
    /// Grows from (or shrinks to) its centre while fading.
    Zoom,
}

impl ItemTransitionKind {
    /// Every item transition kind, in UI order.
    pub const ALL: [ItemTransitionKind; 6] = [
        Self::Fade,
        Self::SlideLeft,
        Self::SlideRight,
        Self::SlideUp,
        Self::SlideDown,
        Self::Zoom,
    ];

    /// A short display name for the item transition, for the UI.
    pub fn label(self) -> &'static str {
        match self {
            Self::Fade => "Fade",
            Self::SlideLeft => "Slide left",
            Self::SlideRight => "Slide right",
            Self::SlideUp => "Slide up",
            Self::SlideDown => "Slide down",
            Self::Zoom => "Zoom",
        }
    }
}

impl ItemTransition {
    /// `t` part way through: `shown` is how much of the item is in (0 gone, 1 fully there).
    /// Slides move towards their side on the way in and out, by the item's own size.
    pub fn apply(&self, t: &Transform, shown: f32, src: (u32, u32)) -> Transform {
        let k = shown.clamp(0.0, 1.0);
        let e = k * k * (3.0 - 2.0 * k);
        let mut out = *t;
        out.opacity = t.opacity * e;
        let (w, h) = t.output_size(src.0, src.1);
        let off = 1.0 - e;
        match self.kind {
            ItemTransitionKind::Fade => {}
            ItemTransitionKind::SlideLeft => out.x += w * off,
            ItemTransitionKind::SlideRight => out.x -= w * off,
            ItemTransitionKind::SlideUp => out.y += h * off,
            ItemTransitionKind::SlideDown => out.y -= h * off,
            ItemTransitionKind::Zoom => {
                let s = 0.6 + 0.4 * e;
                out.scale_x *= s;
                out.scale_y *= s;
                out.x += w * (1.0 - s) / 2.0;
                out.y += h * (1.0 - s) / 2.0;
            }
        }
        out
    }
}

/// OBS-style placement: `transform.x/y` is the item's alignment point, and
/// an optional bounding box scales the source. Resolved once the source's
/// native size is known.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PendingLayout {
    /// OBS alignment flags (left 1, right 2, top 4, bottom 8; 0 = centre).
    pub align: u32,
    /// Bounds width, height, OBS bounds type, bounds alignment.
    pub bounds: Option<(f32, f32, u32, u32)>,
}

fn align_frac(align: u32) -> (f32, f32) {
    let fx = if align & 1 != 0 {
        0.0
    } else if align & 2 != 0 {
        1.0
    } else {
        0.5
    };
    let fy = if align & 4 != 0 {
        0.0
    } else if align & 8 != 0 {
        1.0
    } else {
        0.5
    };
    (fx, fy)
}

impl PendingLayout {
    /// Final top-left based transform for a source of `src_w x src_h`.
    pub fn resolve(&self, t: &Transform, src_w: u32, src_h: u32) -> Transform {
        let w = src_w
            .saturating_sub(t.crop[0].saturating_add(t.crop[2]))
            .max(1) as f32;
        let h = src_h
            .saturating_sub(t.crop[1].saturating_add(t.crop[3]))
            .max(1) as f32;
        let mut out = *t;
        let (ax, ay) = align_frac(self.align);
        // A flipped OBS item is mirrored about its position, so without a bounding box its picture
        // lies on the other side of it.
        let mirrored = |a: f32, flip: bool| if flip { 1.0 - a } else { a };
        match self.bounds {
            Some((bw, bh, kind, balign)) if kind != 0 => {
                let (sx, sy) = match kind {
                    1 => (bw / w, bh / h), // stretch
                    2 => {
                        let s = (bw / w).min(bh / h);
                        (s, s)
                    } // scale inner
                    3 => {
                        let s = (bw / w).max(bh / h);
                        (s, s)
                    } // scale outer
                    4 => (bw / w, bw / w), // to width
                    5 => (bh / h, bh / h), // to height
                    _ => {
                        let s = (bw / w).min(bh / h).min(1.0);
                        (s, s)
                    } // max size only
                };
                let (bx, by) = (t.x - bw * ax, t.y - bh * ay);
                let (cw, ch) = (w * sx, h * sy);
                let (fx, fy) = align_frac(balign);
                out.scale_x = sx;
                out.scale_y = sy;
                out.x = bx + (bw - cw) * fx;
                out.y = by + (bh - ch) * fy;
            }
            _ => {
                out.x = t.x - w * t.scale_x * mirrored(ax, t.flip_x);
                out.y = t.y - h * t.scale_y * mirrored(ay, t.flip_y);
            }
        }
        // OBS rotates about the item's position (its alignment point);
        // Ferrous rotates about the box's centre: move the box so it lands in
        // the same place.
        if t.rotation != 0.0 {
            let (bw, bh) = (w * out.scale_x, h * out.scale_y);
            let (px, py) = (t.x, t.y);
            let (c0x, c0y) = (out.x + bw / 2.0, out.y + bh / 2.0);
            let (c, s) = t.rotation_cs();
            let (dx, dy) = (c0x - px, c0y - py);
            let (cx, cy) = (px + dx * c - dy * s, py + dx * s + dy * c);
            out.x = cx - bw / 2.0;
            out.y = cy - bh / 2.0;
        }
        out
    }
}

fn unity() -> f32 {
    1.0
}

fn track1() -> u32 {
    1
}

/// A named set of placed sources on one canvas.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Scene {
    pub name: String,
    /// Bottom-most first (drawn first), like OBS's list reversed.
    pub items: Vec<SceneItem>,
    /// Layout of the same items on the vertical (9:16) canvas. Items without
    /// an entry are fitted to the canvas width automatically.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub vertical: Vec<VerticalPlacement>,
    /// Used instead of the collection's transition when this scene goes live.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transition: Option<Transition>,
}

/// One item's placement on the vertical (9:16) canvas.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct VerticalPlacement {
    pub item_id: u64,
    pub visible: bool,
    pub transform: Transform,
}

/// A main-canvas placement fitted to the vertical canvas width and centred: what an item without
/// its own vertical placement gets.
pub(crate) fn auto_vertical(t: &Transform, canvas: (u32, u32), main: (u32, u32)) -> Transform {
    let s = canvas.0 as f32 / main.0.max(1) as f32;
    let dy = (canvas.1 as f32 - main.1 as f32 * s) / 2.0;
    Transform {
        x: t.x * s,
        y: t.y * s + dy,
        scale_x: t.scale_x * s,
        scale_y: t.scale_y * s,
        ..*t
    }
}

impl Scene {
    /// Vertical-canvas transform and visibility for an item. Items without
    /// their own placement keep the main layout, scaled to the vertical
    /// width and centred, so the composition looks right until customised.
    pub fn vertical_layout(
        &self,
        item: &SceneItem,
        canvas: (u32, u32),
        main: (u32, u32),
    ) -> (Transform, bool) {
        match self.vertical.iter().find(|p| p.item_id == item.id) {
            Some(p) => (p.transform, p.visible),
            None => (auto_vertical(&item.transform, canvas, main), item.visible),
        }
    }

    /// Mutable placement, created from the automatic layout on first use.
    pub fn vertical_placement_mut(
        &mut self,
        item_id: u64,
        canvas: (u32, u32),
        main: (u32, u32),
    ) -> Option<&mut VerticalPlacement> {
        if !self.vertical.iter().any(|p| p.item_id == item_id) {
            let at = self.items.iter().position(|i| i.id == item_id)?;
            let state = self.group_state(at);
            let (transform, visible) =
                self.vertical_layout_in(&self.items[at], &state, canvas, main);
            self.vertical.push(VerticalPlacement {
                item_id,
                visible,
                transform,
            });
        }
        self.vertical.iter_mut().find(|p| p.item_id == item_id)
    }
}

impl Scene {
    /// An empty scene with this name.
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            items: Vec::new(),
            vertical: Vec::new(),
            transition: None,
        }
    }

    /// Heap bytes owned by this scene's `Vec`s, `String`s, paths and nested filter/source
    /// payloads (not `size_of::<Scene>()`, which is counted by the caller).
    ///
    /// Uses `capacity()`, not `len()`, because a retained snapshot's allocation is what the
    /// process pays for. A `PathBuf`'s capacity is not exposed, so its byte length is used.
    pub fn heap_bytes(&self) -> usize {
        string_bytes(&self.name)
            + self.items.capacity() * std::mem::size_of::<SceneItem>()
            + self.items.iter().map(item_heap_bytes).sum::<usize>()
            + self.vertical.capacity() * std::mem::size_of::<VerticalPlacement>()
            + self.transition.as_ref().map_or(0, Transition::heap_bytes)
    }
}

fn string_bytes(s: &String) -> usize {
    s.capacity()
}

fn path_bytes(p: &Path) -> usize {
    p.as_os_str().len()
}

fn opt_path_bytes(p: &Option<PathBuf>) -> usize {
    p.as_deref().map_or(0, path_bytes)
}

fn opt_string_capacity(s: &Option<String>) -> usize {
    s.as_ref().map_or(0, |v| v.capacity())
}

fn display_id_bytes(id: &Option<crate::source_id::DisplayId>) -> usize {
    id.as_ref().map_or(0, |v| {
        opt_string_capacity(&v.path) + opt_string_capacity(&v.device_name)
    })
}

fn window_id_bytes(id: &Option<crate::source_id::WindowId>) -> usize {
    id.as_ref().map_or(0, |v| {
        opt_string_capacity(&v.class)
            + opt_string_capacity(&v.process)
            + opt_string_capacity(&v.title)
    })
}

fn video_filter_heap_bytes(f: &crate::filters::VideoFilter) -> usize {
    use crate::filters::VideoFilter;
    match f {
        VideoFilter::Lut { path, .. } => path_bytes(path),
        VideoFilter::Plugin { plugin, settings } => plugin.capacity() + settings.capacity(),
        _ => 0,
    }
}

fn audio_filter_heap_bytes(f: &crate::filters::AudioFilter) -> usize {
    use crate::filters::AudioFilter;
    match f {
        AudioFilter::Plugin { plugin, settings } => plugin.capacity() + settings.capacity(),
        AudioFilter::Vst3 {
            path,
            cid,
            name,
            state,
        } => path.capacity() + cid.capacity() + name.capacity() + state.capacity(),
        _ => 0,
    }
}

fn video_filter_vec_bytes(v: &Vec<crate::filters::Filter<crate::filters::VideoFilter>>) -> usize {
    v.capacity() * std::mem::size_of::<crate::filters::Filter<crate::filters::VideoFilter>>()
        + v.iter()
            .map(|f| video_filter_heap_bytes(&f.filter))
            .sum::<usize>()
}

fn audio_filter_vec_bytes(v: &Vec<crate::filters::Filter<crate::filters::AudioFilter>>) -> usize {
    v.capacity() * std::mem::size_of::<crate::filters::Filter<crate::filters::AudioFilter>>()
        + v.iter()
            .map(|f| audio_filter_heap_bytes(&f.filter))
            .sum::<usize>()
}

fn source_heap_bytes(source: &SourceConfig) -> usize {
    match source {
        SourceConfig::DisplayCapture { display_id: id, .. }
        | SourceConfig::DxgiDisplayCapture { display_id: id, .. } => display_id_bytes(id),
        SourceConfig::WindowCapture {
            title_contains,
            window_id: id,
            ..
        } => string_bytes(title_contains) + window_id_bytes(id),
        SourceConfig::GameCapture { program, .. } => string_bytes(program),
        SourceConfig::Image { path } => path_bytes(path),
        SourceConfig::Color { .. } | SourceConfig::TestPattern { .. } => 0,
        SourceConfig::VideoDevice {
            device,
            device_path,
            audio_device,
            ..
        } => {
            string_bytes(device)
                + opt_string_capacity(device_path)
                + opt_string_capacity(audio_device)
        }
        SourceConfig::Text {
            text,
            from_file,
            font,
            ..
        } => string_bytes(text) + opt_path_bytes(from_file) + string_bytes(font),
        SourceConfig::Clock { font, .. } => string_bytes(font),
        SourceConfig::Scene { name } => string_bytes(name),
        SourceConfig::Clone { .. } | SourceConfig::Group => 0,
        SourceConfig::Browser { url, css, .. } => string_bytes(url) + string_bytes(css),
        SourceConfig::LinkReceiver { sender, pin } => string_bytes(sender) + string_bytes(pin),
        SourceConfig::Plugin { plugin, settings } => string_bytes(plugin) + string_bytes(settings),
        SourceConfig::ObsPlugin {
            type_id,
            name,
            settings,
        } => string_bytes(type_id) + string_bytes(name) + string_bytes(settings),
        SourceConfig::ApplicationAudio { process } => string_bytes(process),
        SourceConfig::Media { input, .. } => string_bytes(input),
    }
}

fn item_heap_bytes(item: &SceneItem) -> usize {
    string_bytes(&item.name)
        + source_heap_bytes(&item.source)
        + video_filter_vec_bytes(&item.video_filters)
        + audio_filter_vec_bytes(&item.audio_filters)
}

/// Direction a swipe or slide transition moves.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum TransitionDirection {
    Left,
    Right,
    Up,
    Down,
}

/// How the program scene changes to the next scene.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum TransitionKind {
    Cut,
    Fade,
    FadeToColor {
        bgra: [u8; 4],
    },
    /// Incoming scene slides over the outgoing one.
    Swipe {
        direction: TransitionDirection,
    },
    /// Incoming scene pushes the outgoing one out.
    Slide {
        direction: TransitionDirection,
    },
    /// A video (ideally with alpha, e.g. WebM VP9) played over the switch;
    /// the scene cuts at `cut_point_ms`.
    Stinger {
        path: PathBuf,
        cut_point_ms: u32,
    },
    /// Track-matte stinger: a video's brightness decides where the incoming
    /// scene shows (white = incoming, black = outgoing) while it plays, so a
    /// shape or effect can reveal the new scene. With a layout other than
    /// `Luma`, the video also carries a picture half that is drawn on top.
    Matte {
        path: PathBuf,
        layout: MatteLayout,
        invert: bool,
    },
    /// Luma wipe: a greyscale map decides when each pixel switches (dark
    /// first). `wipe` names a built-in map (OBS's names, e.g. "clock");
    /// `image` overrides it with a picture of your own.
    Luma {
        wipe: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        image: Option<PathBuf>,
        /// Width of the blend band, 0 (hard edge) to 1.
        softness: f32,
        invert: bool,
    },
}

/// How a track-matte video is laid out.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum MatteLayout {
    /// The whole video is the matte (a pre-rendered greyscale matte).
    #[default]
    Luma,
    /// Picture on the left, matte on the right (video twice as wide).
    Horizontal,
    /// Picture on top, matte below (video twice as tall).
    Vertical,
}

impl MatteLayout {
    /// Every matte layout, in UI order.
    pub const ALL: [MatteLayout; 3] = [Self::Luma, Self::Horizontal, Self::Vertical];

    /// A short display name for the matte layout, for the UI.
    pub fn label(self) -> &'static str {
        match self {
            Self::Luma => "Matte only",
            Self::Horizontal => "Picture | matte",
            Self::Vertical => "Picture over matte",
        }
    }
}

impl TransitionKind {
    /// A short display name for the transition, for the UI.
    pub fn label(&self) -> &'static str {
        match self {
            Self::Cut => "Cut",
            Self::Fade => "Fade",
            Self::FadeToColor { .. } => "Fade to Color",
            Self::Swipe { .. } => "Swipe",
            Self::Slide { .. } => "Slide",
            Self::Stinger { .. } => "Stinger",
            Self::Matte { .. } => "Track Matte",
            Self::Luma { .. } => "Luma Wipe",
        }
    }

    /// Every transition kind with its default parameters, for the UI's pick list.
    pub fn all() -> Vec<TransitionKind> {
        vec![
            Self::Cut,
            Self::Fade,
            Self::FadeToColor {
                bgra: [0, 0, 0, 255],
            },
            Self::Swipe {
                direction: TransitionDirection::Left,
            },
            Self::Slide {
                direction: TransitionDirection::Left,
            },
            Self::Stinger {
                path: PathBuf::new(),
                cut_point_ms: 500,
            },
            Self::Matte {
                path: PathBuf::new(),
                layout: MatteLayout::Luma,
                invert: false,
            },
            Self::Luma {
                wipe: "linear-h".into(),
                image: None,
                softness: 0.08,
                invert: false,
            },
        ]
    }
}

/// A scene transition: its kind and duration.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Transition {
    pub kind: TransitionKind,
    pub duration_ms: u32,
    /// How loud a stinger's own sound is: 0 is silent, 1 is as recorded.
    #[serde(default = "full_volume")]
    pub volume: f32,
}

fn full_volume() -> f32 {
    1.0
}

impl Transition {
    /// Heap bytes owned by the transition's optional paths/strings (the kind is otherwise
    /// inline). Used by snapshot accounting; `size_of::<Transition>()` is counted separately.
    pub fn heap_bytes(&self) -> usize {
        match &self.kind {
            TransitionKind::Stinger { path, .. } | TransitionKind::Matte { path, .. } => {
                path_bytes(path)
            }
            TransitionKind::Luma { wipe, image, .. } => string_bytes(wipe) + opt_path_bytes(image),
            TransitionKind::Cut
            | TransitionKind::Fade
            | TransitionKind::FadeToColor { .. }
            | TransitionKind::Swipe { .. }
            | TransitionKind::Slide { .. } => 0,
        }
    }
}

impl Default for Transition {
    fn default() -> Self {
        Self {
            kind: TransitionKind::Fade,
            duration_ms: 300,
            volume: 1.0,
        }
    }
}

/// All scenes in one collection, plus the live scene and the default transition.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SceneCollection {
    pub scenes: Vec<Scene>,
    /// The program (live) scene.
    #[serde(default)]
    pub current: usize,
    #[serde(default)]
    next_id: u64,
    /// Used whenever the program scene changes.
    #[serde(default)]
    pub transition: Transition,
    /// Document schema: 1 until a [`SourceConfig::Group`] exists, 2 after. Absent in a version 1
    /// file. Kept in step by [`SceneCollection::sync_schema_version`]; see [`crate::groups`].
    #[serde(
        default = "crate::groups::schema_v1",
        skip_serializing_if = "crate::groups::is_v1"
    )]
    pub schema_version: u32,
}

impl Default for SceneCollection {
    fn default() -> Self {
        let mut c = Self {
            scenes: vec![Scene::new("Scene")],
            current: 0,
            next_id: 1,
            transition: Transition::default(),
            schema_version: 1,
        };
        let id = c.alloc_id();
        c.scenes[0].items.push(SceneItem {
            id,
            name: "Display Capture".into(),
            source: SourceConfig::DisplayCapture {
                monitor_index: 0,
                display_id: None,
                capture_cursor: true,
                max_fps: 0,
            },
            visible: true,
            locked: false,
            keep_running: false,
            transform: Transform::default(),
            video_filters: Vec::new(),
            audio_filters: Vec::new(),
            audio_tracks: 1,
            audio_monitor: 0,
            audio_volume: 1.0,
            audio_muted: false,
            audio_balance: 0.0,
            audio_sync_ms: 0,
            pending_layout: None,
            color: None,
            show_transition: None,
            hide_transition: None,
            parent: None,
            collapsed: false,
        });
        c
    }
}

impl SceneCollection {
    /// An empty document carrying every collection-level field (`current`, the id cursor,
    /// the collection transition and the schema marker) and **no scenes**.
    ///
    /// This is for snapshot storage: a history entry can keep the cheap scalar/transition
    /// state here and the scenes as shared `Arc<Scene>` values, then rebuild a real
    /// `SceneCollection` when it is restored. It is not a valid document to compose or save
    /// (callers must fill `scenes` first); keeping the id cursor is what stops a redo from
    /// reusing an id that an older snapshot still names.
    pub fn skeleton(&self) -> Self {
        Self {
            scenes: Vec::new(),
            current: self.current,
            next_id: self.next_id,
            transition: self.transition.clone(),
            schema_version: self.schema_version,
        }
    }

    /// Takes the next item id and advances the cursor, so a redo never reuses an id an older
    /// snapshot still names.
    pub fn alloc_id(&mut self) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        id
    }

    /// The scene currently on air (clamped to the last scene when the index is stale).
    ///
    /// Panics if the collection has no scenes: `skeleton()` documents that callers fill `scenes`
    /// first, and `from_json_str` repairs emptiness on load. The explicit expect keeps an empty
    /// collection from underflowing `len() - 1` into a confusing index panic.
    pub fn current_scene(&self) -> &Scene {
        self.scenes
            .get(self.current.min(self.scenes.len().saturating_sub(1)))
            .expect("SceneCollection must contain at least one scene")
    }

    /// The scene currently on air, mutably (clamped to the last scene when the index is stale).
    pub fn current_scene_mut(&mut self) -> &mut Scene {
        let i = self.current.min(self.scenes.len().saturating_sub(1));
        self.scenes
            .get_mut(i)
            .expect("SceneCollection must contain at least one scene")
    }

    /// Appends a scene with this name and returns its index.
    pub fn add_scene(&mut self, name: impl Into<String>) -> usize {
        self.scenes.push(Scene::new(name));
        self.scenes.len() - 1
    }

    /// Removes a scene, keeping at least one.
    pub fn remove_scene(&mut self, index: usize) {
        if self.scenes.len() <= 1 || index >= self.scenes.len() {
            return;
        }
        self.scenes.remove(index);
        if self.current >= self.scenes.len() {
            self.current = self.scenes.len() - 1;
        }
    }

    /// Renames the scene at `index` and rewrites every nested-scene item that referred to it by
    /// name, so the references keep pointing at the same scene.
    ///
    /// Nested scenes are keyed by **name** (`SourceConfig::Scene { name }`), while clones are keyed
    /// by item id and need no rewrite. Renaming to the name of another scene is refused: with two
    /// scenes sharing a name, rewriting a reference would be ambiguous and the renderer would pick
    /// whichever appears first, so the rename would silently retarget it.
    ///
    /// Returns the previous name on success. Nothing changes on an error.
    pub fn rename_scene(
        &mut self,
        index: usize,
        name: impl Into<String>,
    ) -> Result<String, String> {
        let name = name.into();
        let count = self.scenes.len();
        let old = self
            .scenes
            .get(index)
            .ok_or_else(|| format!("scene index {index} is out of range ({count} scenes)"))?
            .name
            .clone();
        if name == old {
            return Ok(old);
        }
        if let Some(other) = self
            .scenes
            .iter()
            .enumerate()
            .find(|(i, s)| *i != index && s.name == name)
            .map(|(i, _)| i)
        {
            return Err(format!(
                "another scene (index {other}) is already named \"{name}\"; nested scenes are \
                 referenced by name, so the rename would retarget them"
            ));
        }
        self.scenes[index].name = name.clone();
        for scene in &mut self.scenes {
            for item in &mut scene.items {
                if let SourceConfig::Scene { name: target } = &mut item.source {
                    if *target == old {
                        *target = name.clone();
                    }
                }
            }
        }
        Ok(old)
    }

    /// Whether adding an item that nests scene `target` to the scene at `scene` would close a
    /// nesting cycle, and the cycle it would close as scene names (`["A", "B", "A"]`).
    ///
    /// Nested scenes are referenced by name, so the walk follows every scene with a matching name
    /// (a hand-edited file with duplicate names is already invalid; treating all of them as targets
    /// is the conservative answer). `target` equal to the scene's own name is a self-cycle.
    ///
    /// This only answers whether a *new* edge would close a loop. A collection that already
    /// contains one still renders: the compositor stops at its depth cap (and the scene doctor
    /// reports `scene_cycle`), so refusing to load or edit it further would strand the user.
    pub fn would_cycle(&self, scene: usize, target: &str) -> Option<Vec<String>> {
        let own = self.scenes.get(scene)?;
        // Breadth-first from every scene named `target`; `parent` rebuilds the path back to it.
        let mut parent: Vec<Option<usize>> = vec![None; self.scenes.len()];
        let mut seen = vec![false; self.scenes.len()];
        let mut queue = VecDeque::new();
        for (i, s) in self.scenes.iter().enumerate() {
            if s.name == target {
                seen[i] = true;
                queue.push_back(i);
            }
        }
        let mut found = None;
        while let Some(i) = queue.pop_front() {
            if i == scene {
                found = Some(i);
                break;
            }
            for item in &self.scenes[i].items {
                let SourceConfig::Scene { name } = &item.source else {
                    continue;
                };
                for (j, s) in self.scenes.iter().enumerate() {
                    if s.name == *name && !seen[j] {
                        seen[j] = true;
                        parent[j] = Some(i);
                        queue.push_back(j);
                    }
                }
            }
        }
        let mut at = found?;
        // `parent` runs from the scene being edited back to `target`; reverse it into a cycle that
        // starts and ends at the scene being edited.
        let mut names = vec![self.scenes[at].name.clone()];
        while let Some(p) = parent[at] {
            names.push(self.scenes[p].name.clone());
            at = p;
        }
        names.reverse();
        names.insert(0, own.name.clone());
        Some(names)
    }

    /// Where `id` lives: (scene index, item index).
    pub(crate) fn locate(&self, id: u64) -> Option<(usize, usize)> {
        self.scenes
            .iter()
            .enumerate()
            .find_map(|(si, sc)| sc.items.iter().position(|i| i.id == id).map(|ii| (si, ii)))
    }

    /// The source a clone of `id` should point at: `id` itself, or, when
    /// `id` is already a clone, what it clones (clones of clones show nothing).
    pub fn clone_target(&self, id: u64) -> Option<u64> {
        let (si, ii) = self.locate(id)?;
        Some(match &self.scenes[si].items[ii].source {
            SourceConfig::Clone { source } => *source,
            _ => id,
        })
    }

    /// Adds, right above `id` in `scene`, a Source Clone showing the same
    /// picture with the same layout. Duplicating without opening the
    /// capture a second time (a webcam can't be opened twice).
    pub fn duplicate_item(&mut self, scene: usize, id: u64) -> Option<u64> {
        let target = self.clone_target(id)?;
        let scene = scene.min(self.scenes.len() - 1);
        // A clone of a group would show nothing (a group has no picture); duplicating a group is
        // not part of v1.
        if self
            .locate(id)
            .is_some_and(|(si, ii)| matches!(self.scenes[si].items[ii].source, SourceConfig::Group))
        {
            return None;
        }
        let at = self.scenes[scene].items.iter().position(|i| i.id == id)?;
        let new_id = self.alloc_id();
        let src = &self.scenes[scene].items[at];
        let mut item = src.clone();
        item.id = new_id;
        item.name = format!("{} copy", src.name);
        item.source = SourceConfig::Clone { source: target };
        item.video_filters = Default::default();
        item.audio_filters = Default::default();
        item.audio_muted = true;
        item.pending_layout = None;
        self.scenes[scene].items.insert(at + 1, item);
        if let Some(p) = self.scenes[scene]
            .vertical
            .iter()
            .find(|p| p.item_id == id)
            .cloned()
        {
            self.scenes[scene].vertical.push(VerticalPlacement {
                item_id: new_id,
                ..p
            });
        }
        Some(new_id)
    }

    /// Pastes a copied item into `scene` (above everything): as a reference (a Source Clone of the
    /// original, nothing opened twice) or a duplicate (its own copy of the source).
    pub fn paste_item(&mut self, scene: usize, copied: &SceneItem, reference: bool) -> u64 {
        let new_id = self.alloc_id();
        let scene = scene.min(self.scenes.len() - 1);
        let mut item = copied.clone();
        item.id = new_id;
        item.pending_layout = None;
        // The group it was in belongs to the scene it was copied from.
        item.parent = None;
        if reference {
            let target = self.clone_target(copied.id).unwrap_or(copied.id);
            if !matches!(copied.source, SourceConfig::Scene { .. }) {
                item.source = SourceConfig::Clone { source: target };
            }
        }
        let taken = |n: &str| self.scenes[scene].items.iter().any(|i| i.name == n);
        if taken(&item.name) {
            let base = item.name.clone();
            item.name = (2..)
                .map(|k| format!("{base} {k}"))
                .find(|n| !taken(n))
                .unwrap_or(base);
        }
        self.scenes[scene].items.push(item);
        new_id
    }

    /// Copies a scene with its layout. Captures (screens, cameras, browsers,
    /// plugins) become clones of the originals so nothing is opened twice;
    /// images, colours, text and the like are copied outright.
    ///
    /// The copy is named `"<name> copy"`, or `"<name> copy 2"`, `"<name> copy 3"`, … when that
    /// name is already taken (scene names stay unique: nested scenes are referenced by name).
    /// It is inserted directly after the original, whose index and active state are unchanged.
    /// Returns the copy's index.
    pub fn duplicate_scene(&mut self, index: usize) -> Option<usize> {
        self.duplicate_scene_as(index, None).ok()
    }

    /// [`Self::duplicate_scene`] under a caller-chosen name.
    ///
    /// `None` (or an empty name) uses the default `"<name> copy"` rule. An explicit name must be
    /// free: scene names are unique because nested scenes are referenced by name, so a duplicate
    /// reusing one would be ambiguous to the renderer and to [`Self::rename_scene`]. Everything
    /// else is copied exactly as [`Self::duplicate_scene`] documents: fresh item ids (so item
    /// state — transform, filters, visibility, audio, transitions — is independent), vertical
    /// placements and group members remapped to those ids, and live captures turned into
    /// [`SourceConfig::Clone`] items of the originals (muted, so the same audio is not mixed
    /// twice) instead of opening a second capture session. The original is untouched.
    pub fn duplicate_scene_as(
        &mut self,
        index: usize,
        name: Option<&str>,
    ) -> Result<usize, String> {
        let count = self.scenes.len();
        let mut copy = self
            .scenes
            .get(index)
            .ok_or_else(|| format!("scene index {index} is out of range ({count} scenes)"))?
            .clone();
        let name = match name.filter(|name| !name.is_empty()) {
            Some(name) => {
                if self.scenes.iter().any(|scene| scene.name == name) {
                    return Err(format!(
                        "another scene is already named \"{name}\"; scene names are unique"
                    ));
                }
                name.to_string()
            }
            None => {
                let stem = format!("{} copy", copy.name);
                let mut candidate = stem.clone();
                let mut n = 2;
                while self.scenes.iter().any(|scene| scene.name == candidate) {
                    candidate = format!("{stem} {n}");
                    n += 1;
                }
                candidate
            }
        };
        copy.name = name;
        // `next_id` can be stale in a collection deserialised from a shell document (the field is
        // private and defaults to 0 when the document omits it). Lift it above every existing item
        // id so the fresh ids below can never collide with an id already in use; the FFI's
        // `alloc_unique_id` exists for the same reason when adding a source.
        let max_id = self
            .scenes
            .iter()
            .flat_map(|scene| scene.items.iter().map(|item| item.id))
            .max()
            .unwrap_or(0);
        if self.next_id <= max_id {
            self.next_id = max_id + 1;
        }
        let mut remap = Vec::new();
        for item in &mut copy.items {
            let old = item.id;
            item.id = self.alloc_id();
            remap.push((old, item.id));
            let live = matches!(
                item.source,
                SourceConfig::DisplayCapture { .. }
                    | SourceConfig::DxgiDisplayCapture { .. }
                    | SourceConfig::WindowCapture { .. }
                    | SourceConfig::GameCapture { .. }
                    | SourceConfig::VideoDevice { .. }
                    | SourceConfig::Browser { .. }
                    | SourceConfig::LinkReceiver { .. }
                    | SourceConfig::Plugin { .. }
                    | SourceConfig::ObsPlugin { .. }
            );
            if live {
                item.source = SourceConfig::Clone { source: old };
                item.audio_muted = true;
            }
        }
        for p in &mut copy.vertical {
            if let Some((_, new)) = remap.iter().find(|(o, _)| *o == p.item_id) {
                p.item_id = *new;
            }
        }
        // A member's `parent` is an item id of this scene: follow the new ids.
        for item in &mut copy.items {
            item.parent = item
                .parent
                .and_then(|old| remap.iter().find(|(o, _)| *o == old).map(|(_, new)| *new));
        }
        let at = index + 1;
        self.scenes.insert(at, copy);
        if self.current >= at {
            self.current += 1;
        }
        Ok(at)
    }

    /// Moves a scene up (-1) or down (+1) the list; returns its new index.
    pub fn move_scene(&mut self, index: usize, delta: isize) -> Option<usize> {
        let to = index
            .checked_add_signed(delta)
            .filter(|t| *t < self.scenes.len() && index < self.scenes.len())?;
        let was_current = self.current == index;
        let other_current = self.current == to;
        self.scenes.swap(index, to);
        if was_current {
            self.current = to;
        } else if other_current {
            self.current = index;
        }
        Some(to)
    }

    /// Adds an item to the scene currently on air and returns its id.
    pub fn add_item(&mut self, name: impl Into<String>, source: SourceConfig) -> u64 {
        let cur = self.current;
        self.add_item_to(cur, name, source)
    }

    /// Adds an item to the scene at `scene` (clamped to the last scene) and returns its id.
    pub fn add_item_to(
        &mut self,
        scene: usize,
        name: impl Into<String>,
        source: SourceConfig,
    ) -> u64 {
        let id = self.alloc_id();
        let scene = scene.min(self.scenes.len().saturating_sub(1));
        self.scenes
            .get_mut(scene)
            .expect("SceneCollection must contain at least one scene")
            .items
            .push(SceneItem {
                id,
                name: name.into(),
                source,
                visible: true,
                locked: false,
                keep_running: false,
                transform: Transform::default(),
                video_filters: Vec::new(),
                audio_filters: Vec::new(),
                audio_tracks: 1,
                audio_monitor: 0,
                audio_volume: 1.0,
                audio_muted: false,
                audio_balance: 0.0,
                audio_sync_ms: 0,
                pending_layout: None,
                color: None,
                show_transition: None,
                hide_transition: None,
                parent: None,
                collapsed: false,
            });
        id
    }

    /// Loads a scene collection from a `.json` file, applying the checks and repairs
    /// [`Self::from_json_str`] does.
    pub fn load(path: &Path) -> anyhow::Result<Self> {
        let text = std::fs::read_to_string(path)?;
        Self::from_json_str(&text)
    }

    /// Parses a collection document, with the checks and repairs `load` applies.
    ///
    /// A document whose `schema_version` is newer than this build understands is refused
    /// **before** it is parsed, with an error naming both versions: the alternative is serde
    /// failing on whatever new tag it meets first, which names the wrong problem. Group links that
    /// cannot be honoured are repaired (see [`SceneCollection::repair_groups`]); a group that
    /// breaks a v1 restriction is a path-named error, never a silently different picture.
    pub fn from_json_str(text: &str) -> anyhow::Result<Self> {
        let mut c = Self::parse_checked(text)?;
        if c.scenes.is_empty() {
            c.scenes.push(Scene::new("Scene"));
        }
        // A hand-edited file can point at a scene that isn't there.
        c.current = c.current.min(c.scenes.len() - 1);
        // Repair id counter in case the file was edited by hand.
        let max = c
            .scenes
            .iter()
            .flat_map(|s| &s.items)
            .map(|i| i.id)
            .max()
            .unwrap_or(0);
        c.next_id = c.next_id.max(max + 1);
        Ok(c)
    }

    /// Parses a collection document and applies the schema, group and transform checks: a newer
    /// `schema_version` is refused by name, bad group links are repaired, a group that breaks a v1
    /// restriction is a path-named error, bad transforms are sanitised, and `schema_version` is
    /// brought in step with the content. Nothing else is repaired (the FFI validates ids and
    /// clamps `current` itself).
    pub fn parse_checked(text: &str) -> anyhow::Result<Self> {
        crate::groups::check_schema_version(text)?;
        let mut c: Self = serde_json::from_str(text)?;
        for note in c.repair_groups() {
            log::warn!("scene groups: {note}");
        }
        c.validate_groups().map_err(anyhow::Error::msg)?;
        c.sanitize_transforms();
        c.sync_schema_version();
        Ok(c)
    }

    /// Repairs hand-edited transforms the draw paths only guard against, so a bad file cannot
    /// produce a zero/negative-scale or non-finite placement: non-finite positions and rotation
    /// become 0, non-finite or non-positive scales become 1.0, and opacity is clamped to 0..=1.
    fn sanitize_transforms(&mut self) {
        for scene in &mut self.scenes {
            for item in &mut scene.items {
                sanitize_transform(&mut item.transform);
            }
            for placement in &mut scene.vertical {
                sanitize_transform(&mut placement.transform);
            }
        }
    }

    /// The document as pretty JSON, with `schema_version` set to what its content needs (2 only
    /// while a group exists), so a collection without groups is written exactly as before.
    pub fn to_json_pretty(&self) -> anyhow::Result<String> {
        let required = self.required_schema_version();
        if self.schema_version == required {
            return Ok(serde_json::to_string_pretty(self)?);
        }
        let mut fixed = self.clone();
        fixed.schema_version = required;
        Ok(serde_json::to_string_pretty(&fixed)?)
    }

    /// Saves the collection to `path` atomically, keeping the previous file as `.json.bak` so a bad
    /// save is never the only copy of someone's scenes.
    pub fn save(&self, path: &Path) -> anyhow::Result<()> {
        // Keep the version that was on disk as `.json.bak`: a bad save (or a load that fell back to
        // defaults) must not be the only copy of someone's scenes.
        crate::paths::write_atomic(path, self.to_json_pretty()?, Some("json.bak"))?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loading_repairs_an_out_of_range_current_scene_and_an_empty_file() {
        let dir = std::env::temp_dir().join("ferrous-scene-load-test");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut c = SceneCollection::default();
        c.add_scene("Two");
        c.current = 1;
        c.save(&dir.join("c.json")).unwrap();
        let text = std::fs::read_to_string(dir.join("c.json"))
            .unwrap()
            .replace("\"current\": 1", "\"current\": 40");
        std::fs::write(dir.join("c.json"), text).unwrap();
        let l = SceneCollection::load(&dir.join("c.json")).unwrap();
        assert_eq!(l.current, l.scenes.len() - 1);
        std::fs::write(dir.join("e.json"), "{\"scenes\": [], \"current\": 3}").unwrap();
        let e = SceneCollection::load(&dir.join("e.json")).unwrap();
        assert_eq!((e.scenes.len(), e.current), (1, 0));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn loading_sanitises_hand_edited_transforms() {
        let mut c = SceneCollection::default();
        c.add_item(
            "Cam",
            SourceConfig::TestPattern {
                width: 640,
                height: 360,
            },
        );
        let t = &mut c.scenes[0].items[0].transform;
        t.scale_x = -2.0;
        t.scale_y = 0.0;
        t.opacity = 2.5;
        t.rotation = 45.0;
        let json = serde_json::to_string(&c).unwrap();
        let loaded = SceneCollection::from_json_str(&json).unwrap();
        let t = &loaded.scenes[0].items[0].transform;
        assert_eq!(
            (t.scale_x, t.scale_y, t.opacity, t.rotation),
            (1.0, 1.0, 1.0, 45.0)
        );
    }

    #[test]
    fn saving_keeps_the_previous_version_as_a_backup() {
        let dir = std::env::temp_dir().join("ferrous-scene-backup-test");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("Default.json");

        let mut c = SceneCollection::default();
        c.add_scene("Two");
        c.save(&path).unwrap();
        let first = std::fs::read_to_string(&path).unwrap();
        assert!(
            !path.with_extension("json.bak").exists(),
            "no backup on first save"
        );

        c.add_scene("Three");
        c.save(&path).unwrap();
        let backup = std::fs::read_to_string(path.with_extension("json.bak")).unwrap();
        assert_eq!(backup, first, "the backup is the version before this save");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn roundtrip_and_ids() {
        let mut c = SceneCollection::default();
        c.add_scene("Gaming");
        c.current = 1;
        let a = c.add_item(
            "Cam",
            SourceConfig::TestPattern {
                width: 640,
                height: 360,
            },
        );
        let b = c.add_item(
            "Logo",
            SourceConfig::Color {
                bgra: [0, 0, 255, 255],
                width: 10,
                height: 10,
            },
        );
        assert_ne!(a, b);
        let json = serde_json::to_string(&c).unwrap();
        let back: SceneCollection = serde_json::from_str(&json).unwrap();
        assert_eq!(back, c);
    }

    #[test]
    fn fit_to_screen_letterboxes() {
        let t = Transform::fit_to(1280, 1024, 1920, 1080);
        let (w, h) = t.output_size(1280, 1024);
        assert!((h - 1080.0).abs() < 0.01);
        assert!((t.x - (1920.0 - w) / 2.0).abs() < 0.01);
    }

    #[test]
    fn scaled_maps_the_canvas_and_leaves_the_source_look_alone() {
        let t = Transform {
            x: 960.0,
            y: 540.0,
            scale_x: 0.5,
            scale_y: 0.25,
            crop: [4, 8, 16, 32],
            opacity: 0.6,
            rotation: 30.0,
            flip_x: true,
            flip_y: false,
            scale_filter: ScaleFilter::Lanczos,
            blend: BlendMode::Screen,
        };
        let s = t.scaled((3840, 2160), (1920, 1080));
        assert_eq!((s.x, s.y), (480.0, 270.0));
        assert_eq!((s.scale_x, s.scale_y), (0.25, 0.125));
        assert_eq!(s.crop, t.crop);
        assert_eq!(s.opacity, t.opacity);
        assert_eq!(s.rotation, t.rotation);
        assert_eq!(s.scale_filter, t.scale_filter);
        assert_eq!(s.blend, t.blend);
        // Same size and the same aspect keep the placement bit-for-bit.
        assert_eq!(t.scaled((1920, 1080), (1920, 1080)), t);
        let e = Transform::default().scaled((640, 360), (320, 180));
        assert_eq!((e.x, e.y, e.scale_x, e.scale_y), (0.0, 0.0, 0.5, 0.5));
    }

    #[test]
    fn scaled_keeps_an_output_size_in_proportion() {
        let t = Transform {
            x: 100.0,
            y: 50.0,
            scale_x: 2.0,
            scale_y: 1.5,
            ..Default::default()
        };
        let base = t.output_size(320, 180);
        let mini = t.scaled((1920, 1080), (960, 540)).output_size(320, 180);
        assert!(((base.0 / 2.0) - mini.0).abs() < 1e-3);
        assert!(((base.1 / 2.0) - mini.1).abs() < 1e-3);
    }

    #[test]
    fn keeps_one_scene() {
        let mut c = SceneCollection::default();
        c.remove_scene(0);
        assert_eq!(c.scenes.len(), 1);
    }

    /// Nested scenes are keyed by name: a rename must retarget every reference, and a save/load
    /// round trip must keep the collection valid (no dangling names).
    #[test]
    fn renaming_a_scene_rewrites_every_nested_reference() {
        let mut c = SceneCollection {
            scenes: vec![Scene::new("A"), Scene::new("B"), Scene::new("C")],
            ..Default::default()
        };
        let b_index = 1;
        c.add_item_to(0, "nest B", SourceConfig::Scene { name: "B".into() });
        c.add_item_to(0, "nest C", SourceConfig::Scene { name: "C".into() });
        // A clone is keyed by item id, not by name: it must survive untouched.
        let cam = c.add_item_to(
            1,
            "cam",
            SourceConfig::Color {
                bgra: [1, 2, 3, 255],
                width: 8,
                height: 8,
            },
        );
        let clone = c.add_item_to(2, "cam clone", SourceConfig::Clone { source: cam });

        assert_eq!(c.rename_scene(b_index, "B renamed").unwrap(), "B");
        let nested: Vec<_> = c.scenes[0]
            .items
            .iter()
            .filter_map(|i| match &i.source {
                SourceConfig::Scene { name } => Some(name.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(nested, vec!["B renamed", "C"]);
        assert!(matches!(
            c.scenes[2].items.iter().find(|i| i.id == clone).unwrap().source,
            SourceConfig::Clone { source } if source == cam
        ));

        // A name another scene already uses is refused: rewriting would be ambiguous.
        let before = c.clone();
        let error = c.rename_scene(b_index, "C").unwrap_err();
        assert!(error.contains("already named \"C\""), "{error}");
        assert_eq!(c, before);

        // The renamed collection saves and loads unchanged, references included.
        let dir = std::env::temp_dir().join("ferrous-scene-rename-test");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("c.json");
        c.save(&path).unwrap();
        let loaded = SceneCollection::load(&path).unwrap();
        assert_eq!(loaded, c);
        assert!(loaded.scenes[0].items.iter().any(|i| match &i.source {
            SourceConfig::Scene { name } => name == "B renamed",
            _ => false,
        }));
        // Renaming out of range changes nothing and says which index failed.
        let mut unchanged = c.clone();
        let error = unchanged.rename_scene(99, "X").unwrap_err();
        assert!(error.contains("out of range"), "{error}");
        assert_eq!(unchanged, c);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Cycles are found by name (a scene may nest a scene that is already on the path). The
    /// reported path names the scenes from the edited scene back to itself.
    #[test]
    fn would_cycle_names_the_nesting_path() {
        let mut c = SceneCollection {
            scenes: vec![
                Scene::new("A"),
                Scene::new("B"),
                Scene::new("C"),
                Scene::new("D"),
                Scene::new("E"),
            ],
            ..Default::default()
        };
        c.add_item_to(0, "nest B", SourceConfig::Scene { name: "B".into() });
        c.add_item_to(1, "nest C", SourceConfig::Scene { name: "C".into() });
        c.add_item_to(2, "nest D", SourceConfig::Scene { name: "D".into() });
        c.add_item_to(3, "nest E", SourceConfig::Scene { name: "E".into() });

        // Edges forward along the chain are safe: A -> C, B -> D and C -> E do not close a loop.
        assert_eq!(c.would_cycle(0, "C"), None);
        assert_eq!(c.would_cycle(1, "D"), None);
        assert_eq!(c.would_cycle(2, "E"), None);
        // An edge back up the chain is a cycle: D -> A closes D -> A -> B -> C -> D.
        assert_eq!(
            c.would_cycle(3, "A"),
            Some(vec![
                "D".into(),
                "A".into(),
                "B".into(),
                "C".into(),
                "D".into(),
            ])
        );
        // A -> A is a self-cycle.
        assert_eq!(c.would_cycle(0, "A"), Some(vec!["A".into(), "A".into()]));

        // E nests A, so A -> D (D -> E -> A) closes A -> D -> E -> A.
        c.add_item_to(4, "nest A", SourceConfig::Scene { name: "A".into() });
        assert_eq!(
            c.would_cycle(0, "D"),
            Some(vec!["A".into(), "D".into(), "E".into(), "A".into(),])
        );
        // From D's point of view, nesting C closes D -> E -> A -> B -> C -> D.
        assert_eq!(
            c.would_cycle(2, "D"),
            Some(vec![
                "C".into(),
                "D".into(),
                "E".into(),
                "A".into(),
                "B".into(),
                "C".into(),
            ])
        );
        // Editing a scene that is not in the loop is still safe.
        let mut other = c.clone();
        other.add_scene("F");
        assert_eq!(other.would_cycle(5, "A"), None);
    }
}

#[cfg(test)]
mod rotation_tests {
    use super::*;

    fn close(a: (f32, f32), b: (f32, f32)) -> bool {
        (a.0 - b.0).abs() < 1e-3 && (a.1 - b.1).abs() < 1e-3
    }

    #[test]
    fn corners_rotate_clockwise_about_centre() {
        // 100x50 box at (0,0), centre (50,25), rotated 90° clockwise.
        let t = Transform {
            rotation: 90.0,
            ..Default::default()
        };
        let k = t.corners(100, 50);
        // Top-left (-50,-25) from centre goes to (25,-50) from centre.
        assert!(close(k[0], (75.0, -25.0)), "{:?}", k[0]);
        assert!(close(k[2], (25.0, 75.0)), "{:?}", k[2]);
        let b = t.bounds(100, 50);
        assert!(
            close((b.0, b.1), (25.0, -25.0)) && close((b.2, b.3), (75.0, 75.0)),
            "{b:?}"
        );
        assert!(t.contains(100, 50, 50.0, 70.0));
        assert!(!t.contains(100, 50, 90.0, 25.0));
        assert!(!Transform::default().is_rotated());
        assert!(!Transform {
            rotation: 360.0,
            ..Default::default()
        }
        .is_rotated());
        assert!(t.is_rotated());
    }

    #[test]
    fn local_coordinates_round_trip() {
        let t = Transform {
            x: 10.0,
            y: 20.0,
            scale_x: 2.0,
            scale_y: 1.5,
            rotation: 33.0,
            ..Default::default()
        };
        for (i, c) in t.corners(40, 30).iter().enumerate() {
            let l = t.to_local(40, 30, c.0, c.1);
            let want = [(0.0, 0.0), (80.0, 0.0), (80.0, 45.0), (0.0, 45.0)][i];
            assert!(close(l, want), "{i}: {l:?}");
        }
    }

    #[test]
    fn obs_rotation_about_the_position_point() {
        // OBS: top-left aligned 200x100 at (500,300) rotated 90°: the box
        // swings clockwise about (500,300), so it hangs down-left of it.
        let pl = PendingLayout {
            align: 5,
            bounds: None,
        };
        let t = Transform {
            x: 500.0,
            y: 300.0,
            rotation: 90.0,
            ..Default::default()
        };
        let r = pl.resolve(&t, 200, 100);
        let b = r.bounds(200, 100);
        assert!(
            close((b.0, b.1), (400.0, 300.0)) && close((b.2, b.3), (500.0, 500.0)),
            "{b:?}"
        );
        // The pivot (OBS's top-left corner) stays put.
        assert!(close(r.corners(200, 100)[0], (500.0, 300.0)));
    }

    #[test]
    fn handles_scale_crop_and_keep_the_opposite_side_put() {
        let t = Transform {
            x: 100.0,
            y: 50.0,
            ..Default::default()
        };
        let near =
            |a: (f32, f32), b: (f32, f32)| (a.0 - b.0).abs() < 0.6 && (a.1 - b.1).abs() < 0.6;
        // Bottom-right corner: proportional, top-left stays put.
        let r = t.drag_handle(
            400,
            200,
            (1.0, 1.0),
            (40.0, 5.0),
            HandleDrag::Scale { free: false },
        );
        assert!((r.scale_x - 1.1).abs() < 1e-4 && (r.scale_y - 1.1).abs() < 1e-4);
        assert!(near((r.x, r.y), (100.0, 50.0)));
        // Shift: free aspect.
        let r = t.drag_handle(
            400,
            200,
            (1.0, 1.0),
            (40.0, 20.0),
            HandleDrag::Scale { free: true },
        );
        assert!((r.scale_x - 1.1).abs() < 1e-4 && (r.scale_y - 1.1).abs() < 1e-4);
        let r = t.drag_handle(
            400,
            200,
            (1.0, 1.0),
            (40.0, 40.0),
            HandleDrag::Scale { free: true },
        );
        assert!((r.scale_x - 1.1).abs() < 1e-4 && (r.scale_y - 1.2).abs() < 1e-4);
        // Left edge: keeps the shape too (both scales follow), right edge stays.
        let r = t.drag_handle(
            400,
            200,
            (0.0, 0.5),
            (40.0, 0.0),
            HandleDrag::Scale { free: false },
        );
        assert!((r.scale_x - 0.9).abs() < 1e-4 && (r.scale_y - 0.9).abs() < 1e-4);
        assert!(near(
            r.point(400, 200, 1.0, 0.5),
            t.point(400, 200, 1.0, 0.5)
        ));
        // Shift on an edge stretches that axis only.
        let r = t.drag_handle(
            400,
            200,
            (0.0, 0.5),
            (40.0, 0.0),
            HandleDrag::Scale { free: true },
        );
        assert!((r.scale_x - 0.9).abs() < 1e-4 && r.scale_y == 1.0);
        // An item stretched earlier keeps its distortion's ratio, not a square one.
        let stretched = Transform {
            scale_x: 2.0,
            scale_y: 1.0,
            ..t
        };
        let r = stretched.drag_handle(
            400,
            200,
            (1.0, 1.0),
            (80.0, 0.0),
            HandleDrag::Scale { free: false },
        );
        assert!((r.scale_x / r.scale_y - 2.0).abs() < 1e-4);
        // Alt on the left edge: crop 40 px; the picture doesn't move.
        let r = t.drag_handle(400, 200, (0.0, 0.5), (40.0, 0.0), HandleDrag::Crop);
        assert_eq!(r.crop, [40, 0, 0, 0]);
        assert!(
            near((r.x, r.y), (140.0, 50.0)),
            "left edge moved in by the crop"
        );
        assert_eq!(r.output_size(400, 200), (360.0, 200.0));
        // Dragging back out restores it, never below zero.
        let back = r.drag_handle(400, 200, (0.0, 0.5), (-100.0, 0.0), HandleDrag::Crop);
        assert_eq!(back.crop, [0, 0, 0, 0]);
        // Rotated box: the anchor corner stays put.
        let rot = Transform {
            x: 100.0,
            y: 50.0,
            rotation: 30.0,
            ..Default::default()
        };
        let r = rot.drag_handle(
            400,
            200,
            (1.0, 1.0),
            (30.0, 30.0),
            HandleDrag::Scale { free: false },
        );
        assert!(near(
            r.point(400, 200, 0.0, 0.0),
            rot.point(400, 200, 0.0, 0.0)
        ));
        assert!(r.scale_x > 1.0);
        // Crop on a rotated box: the far side stays put too.
        let r = rot.drag_handle(400, 200, (1.0, 0.5), (-50.0, 0.0), HandleDrag::Crop);
        assert!(r.crop[2] > 0);
        assert!(near(
            r.point(400, 200, 0.0, 0.5),
            rot.point(400, 200, 0.0, 0.5)
        ));
    }

    #[test]
    fn duplicating_an_item_clones_it_instead_of_reopening_the_capture() {
        let mut c = SceneCollection::default();
        let cam = c.add_item(
            "Cam",
            SourceConfig::VideoDevice {
                device: "x".into(),
                device_path: None,
                resolution: None,
                fps: None,
                audio_device: None,
            },
        );
        let copy = c.duplicate_item(0, cam).unwrap();
        let it = c.scenes[0].items.iter().find(|i| i.id == copy).unwrap();
        assert_eq!(it.source, SourceConfig::Clone { source: cam });
        assert_eq!(it.name, "Cam copy");
        // A copy of a copy points at the original.
        let again = c.duplicate_item(0, copy).unwrap();
        let it = c.scenes[0].items.iter().find(|i| i.id == again).unwrap();
        assert_eq!(it.source, SourceConfig::Clone { source: cam });
        assert!(c.duplicate_item(0, 9999).is_none());
    }

    #[test]
    fn duplicating_a_scene_keeps_cheap_sources_and_clones_captures() {
        let mut c = SceneCollection::default();
        let n = c.scenes[0].items.len();
        let color = c.add_item(
            "Bg",
            SourceConfig::Color {
                bgra: [1, 2, 3, 255],
                width: 8,
                height: 8,
            },
        );
        let disp = c.add_item(
            "Screen",
            SourceConfig::DisplayCapture {
                monitor_index: 0,
                display_id: None,
                capture_cursor: true,
                max_fps: 0,
            },
        );
        let at = c.duplicate_scene(0).unwrap();
        assert_eq!(at, 1);
        assert_eq!(c.scenes.len(), 2);
        let copy = &c.scenes[1];
        assert_eq!(copy.name, format!("{} copy", c.scenes[0].name));
        assert_eq!(copy.items.len(), n + 2);
        let mut ids: Vec<u64> = c
            .scenes
            .iter()
            .flat_map(|s| s.items.iter().map(|i| i.id))
            .collect();
        let total = ids.len();
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(ids.len(), total, "ids must stay unique across scenes");
        assert!(matches!(copy.items[n].source, SourceConfig::Color { .. }));
        assert_eq!(
            copy.items[n + 1].source,
            SourceConfig::Clone { source: disp }
        );
        let _ = color;
    }

    #[test]
    fn duplicate_scene_names_stay_unique_and_the_copy_is_independent() {
        let mut c = SceneCollection::default();
        c.scenes[0].items[0].visible = false;
        c.current = 0;
        let first = c.duplicate_scene(0).unwrap();
        let second = c.duplicate_scene(0).unwrap();
        assert_eq!(first, 1);
        // The second copy also lands directly after the original, pushing the first copy down.
        assert_eq!(second, 1);
        assert_eq!(c.scenes[first].name, "Scene copy 2");
        assert_eq!(c.scenes[2].name, "Scene copy");
        // Duplicating the active scene leaves it active (the copies are not selected).
        assert_eq!(c.current, 0);
        // The copy is a deep item copy: editing it does not touch the original.
        let copied = 2;
        let id = c.scenes[copied].items[0].id;
        assert_ne!(id, c.scenes[0].items[0].id);
        let item = c.scenes[copied]
            .items
            .iter_mut()
            .find(|i| i.id == id)
            .unwrap();
        item.visible = true;
        item.transform.x = 42.0;
        assert!(!c.scenes[0].items[0].visible);
        assert_eq!(c.scenes[0].items[0].transform.x, 0.0);
        // An explicit name must be free; an empty one falls back to the default rule.
        assert!(c.duplicate_scene_as(0, Some("Scene copy")).is_err());
        let third = c.duplicate_scene_as(0, Some("")).unwrap();
        assert_eq!(c.scenes[third].name, "Scene copy 3");
    }

    #[test]
    fn duplicate_scene_repairs_a_stale_id_counter() {
        let mut c = SceneCollection::default();
        let existing = c.scenes[0].items[0].id;
        c.next_id = 0; // a document that omitted the private counter
        let at = c.duplicate_scene(0).unwrap();
        assert_ne!(c.scenes[at].items[0].id, existing);
        assert!(c.scenes[at].items[0].id > existing);
    }

    #[test]
    fn moving_a_scene_keeps_the_current_one_current() {
        let mut c = SceneCollection::default();
        c.add_scene("B");
        c.add_scene("C");
        c.current = 0;
        assert_eq!(c.move_scene(0, 1), Some(1));
        assert_eq!(c.current, 1);
        assert_eq!(c.scenes[1].name, "Scene");
        assert_eq!(c.move_scene(2, 1), None);
        assert_eq!(c.move_scene(0, -1), None);
        c.current = 2;
        c.move_scene(0, 1);
        assert_eq!(c.current, 2);
    }

    #[test]
    fn item_transitions_run_from_gone_to_fully_shown() {
        let t = Transform {
            x: 100.0,
            y: 50.0,
            ..Transform::default()
        };
        let slide = ItemTransition {
            kind: ItemTransitionKind::SlideLeft,
            ms: 500,
        };
        let gone = slide.apply(&t, 0.0, (200, 100));
        assert_eq!(gone.opacity, 0.0);
        assert_eq!(gone.x, 300.0);
        assert_eq!(slide.apply(&t, 1.0, (200, 100)), t);
        let mid = slide.apply(&t, 0.5, (200, 100));
        assert!(mid.opacity > 0.4 && mid.opacity < 0.6 && mid.x > 100.0 && mid.x < 300.0);
        let zoom = ItemTransition {
            kind: ItemTransitionKind::Zoom,
            ms: 500,
        }
        .apply(&t, 0.0, (200, 100));
        assert!((zoom.scale_x - 0.6).abs() < 1e-5 && (zoom.x - (100.0 + 200.0 * 0.2)).abs() < 1e-3);
    }

    #[test]
    fn paste_reference_clones_the_source_and_paste_duplicate_copies_it() {
        let mut c = SceneCollection::default();
        let orig = c.scenes[0].items[0].clone();
        let r = c.paste_item(0, &orig, true);
        let d = c.paste_item(0, &orig, false);
        let find = |id| {
            c.scenes[0]
                .items
                .iter()
                .find(|i| i.id == id)
                .unwrap()
                .clone()
        };
        assert!(matches!(find(r).source, SourceConfig::Clone { source } if source == orig.id));
        assert_eq!(find(d).source, orig.source);
        let names: Vec<_> = c.scenes[0].items.iter().map(|i| i.name.clone()).collect();
        assert_eq!(
            names.iter().collect::<std::collections::HashSet<_>>().len(),
            names.len(),
            "{names:?}"
        );
    }

    #[test]
    fn new_item_settings_default_to_the_old_behaviour_and_round_trip() {
        let mut c = SceneCollection::default();
        let json = serde_json::to_string(&c).unwrap();
        assert!(
            !json.contains("scale_filter")
                && !json.contains("blend")
                && !json.contains("show_transition"),
            "{json}"
        );
        c.scenes[0].items[0].transform.blend = BlendMode::Screen;
        c.scenes[0].items[0].transform.scale_filter = ScaleFilter::Lanczos;
        c.scenes[0].items[0].color = Some([1, 2, 3]);
        let back: SceneCollection =
            serde_json::from_str(&serde_json::to_string(&c).unwrap()).unwrap();
        assert_eq!(back, c);
    }
}

#[cfg(test)]
mod source_id_tests {
    use super::*;

    #[test]
    fn stable_source_ids_round_trip_and_legacy_documents_still_load() {
        let mut c = SceneCollection::default();
        c.add_item(
            "Screen",
            SourceConfig::DisplayCapture {
                monitor_index: 1,
                display_id: Some(DisplayId {
                    path: Some(r"\\?\DISPLAY#GSM5B7F#5&2a1b2c3d&0&UID4352#{e6f07b5f}".into()),
                    adapter_luid: Some(0x0000_0001_0000_0002),
                    target_id: Some(4352),
                    device_name: Some(r"\\.\DISPLAY2".into()),
                }),
                capture_cursor: true,
                max_fps: 60,
            },
        );
        c.add_item(
            "Window",
            SourceConfig::WindowCapture {
                title_contains: "Untitled - Notepad".into(),
                window_id: Some(WindowId {
                    hwnd: Some(0x1A2B3C),
                    class: Some("Notepad".into()),
                    process: Some("notepad.exe".into()),
                    process_started: Some(133_000_000_000_000_000),
                    title: Some("Untitled - Notepad".into()),
                }),
                capture_cursor: false,
                max_fps: 0,
            },
        );
        c.add_item(
            "Cam",
            SourceConfig::VideoDevice {
                device: "Logitech BRIO".into(),
                device_path: Some(
                    r"\\?\usb#vid_046d&pid_085e&mi_00#7&2a1b2c3d&0&0000#{65e8773d}".into(),
                ),
                resolution: Some([1920, 1080]),
                fps: Some(30),
                audio_device: None,
            },
        );

        let json = serde_json::to_string(&c).unwrap();
        for key in ["display_id", "window_id", "device_path"] {
            assert!(
                json.contains(&format!("\"{key}\"")),
                "{key} missing: {json}"
            );
        }
        let back: SceneCollection = serde_json::from_str(&json).unwrap();
        assert_eq!(back, c, "the ids are part of the document");

        // A document written before the ids existed loads with `None` and is re-saved unchanged:
        // the legacy fields alone address the source.
        let mut legacy = SceneCollection::default();
        legacy.add_item(
            "Window",
            SourceConfig::WindowCapture {
                title_contains: "Notepad".into(),
                window_id: None,
                capture_cursor: true,
                max_fps: 0,
            },
        );
        legacy.add_item(
            "Cam",
            SourceConfig::VideoDevice {
                device: "USB Video Device".into(),
                device_path: None,
                resolution: None,
                fps: None,
                audio_device: None,
            },
        );
        let legacy_json = serde_json::to_string(&legacy).unwrap();
        for key in ["display_id", "window_id", "device_path"] {
            assert!(
                !legacy_json.contains(&format!("\"{key}\"")),
                "{legacy_json}"
            );
        }
        let loaded: SceneCollection = serde_json::from_str(&legacy_json).unwrap();
        assert_eq!(loaded, legacy);
        assert!(matches!(
            &loaded.scenes[0].items[0].source,
            SourceConfig::DisplayCapture {
                monitor_index: 0,
                display_id: None,
                ..
            }
        ));
        assert!(matches!(
            &loaded.scenes[0].items[1].source,
            SourceConfig::WindowCapture { window_id: None, title_contains, .. }
                if title_contains == "Notepad"
        ));
        assert!(matches!(
            &loaded.scenes[0].items[2].source,
            SourceConfig::VideoDevice { device_path: None, device, .. } if device == "USB Video Device"
        ));
    }

    #[test]
    fn stable_source_ids_survive_save_and_load() {
        let dir = std::env::temp_dir().join("ferrous-scene-source-ids-test");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("ids.json");

        let mut c = SceneCollection::default();
        c.add_item(
            "Screen",
            SourceConfig::DxgiDisplayCapture {
                monitor_index: 0,
                display_id: Some(DisplayId {
                    path: None,
                    adapter_luid: Some(-7),
                    target_id: Some(2),
                    device_name: Some(r"\\.\DISPLAY1".into()),
                }),
                capture_cursor: true,
                max_fps: 0,
            },
        );
        c.save(&path).unwrap();
        let loaded = SceneCollection::load(&path).unwrap();
        assert_eq!(loaded, c);
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("\"display_id\"") && text.contains("adapter_luid"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn browser_capture_size_rounds_floors_and_never_upscales() {
        // Shown at its own size: capture the whole page (the supersample cap is the page itself).
        assert_eq!(browser_capture_size((1920, 1080), (1.0, 1.0)), (1920, 1080));
        // Shown at a third: two samples per shown pixel, still even.
        assert_eq!(
            browser_capture_size((1920, 1080), (1.0 / 3.0, 1.0 / 3.0)),
            (1280, 720)
        );
        // Odd sizes round the capture up to even, but never past the page's own even size.
        assert_eq!(browser_capture_size((1919, 1079), (0.3, 0.3)), (1152, 648));
        assert_eq!(browser_capture_size((801, 601), (1.0, 1.0)), (800, 600));
        // Tiny items keep a sane floor.
        assert_eq!(browser_capture_size((1920, 1080), (0.001, 0.001)), (64, 64));
        // Larger than the page (or a negative scale) never asks for an upscale.
        assert_eq!(browser_capture_size((1920, 1080), (2.0, 2.0)), (1920, 1080));
        assert_eq!(browser_capture_size((1920, 1080), (-1.0, 0.0)), (64, 64));
        // The absolute ceiling applies even to a huge page.
        assert_eq!(browser_capture_size((7680, 4320), (1.0, 1.0)), (3840, 2160));
        // A sub-16 px native is capped at its own even size, not upscaled to 16.
        assert_eq!(browser_capture_size((8, 8), (1.0, 1.0)), (8, 8));
        assert_eq!(browser_capture_size((15, 9), (1.0, 1.0)), (14, 8));
    }
}

#[cfg(test)]
mod snapshot_support_tests {
    use super::*;
    use crate::filters::{AudioFilter, Filter, VideoFilter};
    use std::path::PathBuf;

    /// A skeleton is the cheap collection-level state a history entry keeps beside its shared
    /// scenes: no scenes, but the id cursor, current scene, transition and schema marker survive.
    #[test]
    fn a_skeleton_carries_the_collection_fields_and_no_scenes() {
        let mut c = SceneCollection::default();
        c.scenes.push(Scene::new("B"));
        c.current = 1;
        c.schema_version = 2;
        c.transition = Transition {
            kind: TransitionKind::Luma {
                wipe: "clock".into(),
                image: Some(PathBuf::from(r"D:\masks\clock.png")),
                softness: 0.1,
                invert: false,
            },
            duration_ms: 450,
            volume: 0.5,
        };
        let next_id = c.alloc_id();
        let s = c.skeleton();
        assert!(s.scenes.is_empty());
        assert_eq!(s.current, 1);
        assert_eq!(s.schema_version, 2);
        assert_eq!(s.transition, c.transition);
        assert_eq!(s.next_id, next_id + 1, "the id cursor is kept");
    }

    /// The accounting must include heap payloads, not only `size_of`: strings, paths and a VST3
    /// state are what make a plugin-heavy snapshot expensive.
    #[test]
    fn scene_heap_bytes_counts_strings_paths_and_filter_state() {
        let mut c = SceneCollection::default();
        c.add_item(
            "n",
            SourceConfig::Media {
                input: "p".repeat(200),
                looping: true,
                hw_decode: true,
            },
        );
        let s = &mut c.scenes[0];
        s.name = "s".repeat(64);
        s.items[0].name = "i".repeat(100);
        s.items[0].video_filters.push(Filter::new(VideoFilter::Lut {
            path: PathBuf::from("L".repeat(128)),
            amount: 0.5,
        }));
        s.items[0]
            .audio_filters
            .push(Filter::new(AudioFilter::Vst3 {
                path: "a".repeat(32),
                cid: "b".repeat(32),
                name: "c".repeat(32),
                state: "d".repeat(1024),
            }));
        let heap = s.heap_bytes();
        assert!(heap >= 64 + 100 + 200 + 128 + 1024, "{heap}");
        assert!(heap > std::mem::size_of::<Scene>(), "{heap}");
    }
}
