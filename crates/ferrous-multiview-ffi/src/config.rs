//! The `ferrous.multiview/1` config and its documented limits.

use serde::Serialize;

pub(crate) const SCHEMA: &str = "ferrous.multiview/1";

/// Columns and rows are 0..=6 (0 = derive). A grid never holds more than 6 x 6 = 36 tiles.
pub(crate) const MAX_GRID: u32 = 6;
pub(crate) const MAX_TILES: u32 = MAX_GRID * MAX_GRID;
pub(crate) const MAX_GAP_PX: u32 = 64;
pub(crate) const MAX_MARGIN_PX: u32 = 256;
pub(crate) const MAX_LABEL_CHARS: u32 = 128;
pub(crate) const MAX_ID_CHARS: usize = 64;

/// Projector window limits (pixels on the virtual desktop).
pub(crate) const MIN_WINDOW_W: i64 = 160;
pub(crate) const MIN_WINDOW_H: i64 = 90;
pub(crate) const MAX_WINDOW: i64 = 16384;
pub(crate) const MAX_WINDOW_POS: i64 = 32768;

/// Canvas limits for geometry (the size the grid is laid out in).
pub(crate) const MIN_CANVAS_W: u32 = 64;
pub(crate) const MIN_CANVAS_H: u32 = 36;
pub(crate) const MAX_CANVAS: u32 = 16384;

/// The config text bound.
pub(crate) const MAX_CONFIG_BYTES: usize = 1024 * 1024;

pub(crate) const FITS: [&str; 3] = ["contain", "cover", "stretch"];
pub(crate) const POSITIONS: [&str; 4] = ["top-left", "top-right", "bottom-left", "bottom-right"];
pub(crate) const TARGETS: [&str; 3] = ["scene", "program", "multiview"];

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Config {
    pub schema: String,
    pub auto_grid: bool,
    pub columns: u32,
    pub rows: u32,
    pub gap_px: u32,
    pub margin_px: u32,
    pub background: String,
    pub labels: Labels,
    pub safe_area: bool,
    pub tiles: Vec<Tile>,
    pub projectors: Vec<Projector>,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Labels {
    pub enabled: bool,
    pub position: String,
    pub max_chars: u32,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Tile {
    pub index: u32,
    pub scene: Option<String>,
    pub label_override: Option<String>,
    pub fit: String,
    pub muted: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct Projector {
    pub id: String,
    pub target: String,
    pub scene: Option<String>,
    pub display: Option<String>,
    pub fullscreen: bool,
    pub window: Option<Window>,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub struct Window {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            schema: SCHEMA.into(),
            auto_grid: true,
            columns: 0,
            rows: 0,
            gap_px: 4,
            margin_px: 8,
            background: "#101014".into(),
            labels: Labels::default(),
            safe_area: false,
            tiles: Vec::new(),
            projectors: Vec::new(),
        }
    }
}

impl Default for Labels {
    fn default() -> Self {
        Self {
            enabled: true,
            position: "bottom-left".into(),
            max_chars: 24,
        }
    }
}

impl Default for Tile {
    fn default() -> Self {
        Self {
            index: 0,
            scene: None,
            label_override: None,
            fit: "contain".into(),
            muted: false,
        }
    }
}
