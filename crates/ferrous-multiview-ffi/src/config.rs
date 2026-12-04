//! The `ferrous.multiview/1` and `ferrous.multiview/2` documents and their documented limits.
//!
//! The grid (spacing, labels, safe area, tiles) is identical in both versions, so it lives in
//! [`Grid`]. Version 2 adds the flattened-grid [`Output`] and replaces the projector model
//! (`{id, target, scene, display, fullscreen, window}`) with a projector window that shows a set of
//! tiles on a display (`{display, fullscreen, label, tiles}`). Version 1 documents are parsed with
//! their own projector model and their own strict field set; the version the document states is the
//! version that is validated.

use serde::Serialize;

pub(crate) const SCHEMA_V1: &str = "ferrous.multiview/1";
pub(crate) const SCHEMA_V2: &str = "ferrous.multiview/2";

/// Columns and rows are 0..=6 (0 = derive). A grid never holds more than 6 x 6 = 36 tiles.
pub(crate) const MAX_GRID: u32 = 6;
pub(crate) const MAX_TILES: u32 = MAX_GRID * MAX_GRID;
pub(crate) const MAX_GAP_PX: u32 = 64;
pub(crate) const MAX_MARGIN_PX: u32 = 256;
pub(crate) const MAX_LABEL_CHARS: u32 = 128;
pub(crate) const MAX_ID_CHARS: usize = 64;

/// At most this many projector windows. Each one is a window (and, for the renderer later, a
/// target to compose), so the list is bounded rather than "as many as the document says".
pub(crate) const MAX_PROJECTORS: u32 = 8;
/// Highest display index a document may name. Existence is checked against the display count the
/// shell passes to `ferrous_multiview_validate_displays_json`; this bound only catches typos.
pub(crate) const MAX_DISPLAY: u32 = 15;

/// Projector window limits (pixels on the virtual desktop, `ferrous.multiview/1` windows).
pub(crate) const MIN_WINDOW_W: i64 = 160;
pub(crate) const MIN_WINDOW_H: i64 = 90;
pub(crate) const MAX_WINDOW: i64 = 16384;
pub(crate) const MAX_WINDOW_POS: i64 = 32768;

/// Canvas limits for geometry (the size the grid is laid out in).
pub(crate) const MIN_CANVAS_W: u32 = 64;
pub(crate) const MIN_CANVAS_H: u32 = 36;
pub(crate) const MAX_CANVAS: u32 = 16384;

/// Flattened-grid output limits (the `ferrous.multiview/2` `output` object).
pub(crate) const DEFAULT_OUTPUT_W: u32 = 1920;
pub(crate) const DEFAULT_OUTPUT_H: u32 = 1080;
pub(crate) const DEFAULT_FPS: u32 = 30;
pub(crate) const MIN_FPS: u32 = 1;
pub(crate) const MAX_FPS: u32 = 240;

/// The config text bound.
pub(crate) const MAX_CONFIG_BYTES: usize = 1024 * 1024;

pub(crate) const FITS: [&str; 3] = ["contain", "cover", "stretch"];
pub(crate) const POSITIONS: [&str; 4] = ["top-left", "top-right", "bottom-left", "bottom-right"];
pub(crate) const TARGETS: [&str; 3] = ["scene", "program", "multiview"];

/// The grid, labels and tiles: the part both document versions share, and everything the geometry
/// needs. A tile means the same thing in `/1` and `/2`.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Grid {
    pub auto_grid: bool,
    pub columns: u32,
    pub rows: u32,
    pub gap_px: u32,
    pub margin_px: u32,
    pub background: String,
    pub labels: Labels,
    pub safe_area: bool,
    pub tiles: Vec<Tile>,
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

/// The flattened grid the renderer will compose and each projector window will sample.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Output {
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    /// `null` inherits the grid `background`.
    pub background: Option<String>,
}

/// A `ferrous.multiview/2` projector: a window on a display showing a set of tiles. A one-tile
/// list is a full-window single-scene projector. The display identity is its index, so it must be
/// unique and it must exist.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct Projector {
    pub display: u32,
    pub fullscreen: bool,
    pub label: Option<String>,
    pub tiles: Vec<u32>,
}

/// A `ferrous.multiview/1` projector, kept exactly as it was so `/1` documents round-trip and a
/// `/1`-only client keeps working.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct ProjectorV1 {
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

/// A parsed document: the version its `schema` names, plus what that version carries. Absent
/// `schema` means `/1` (the pre-v2 behaviour). `to_json` writes the same version back out, so a
/// `/1` document round-trips unchanged.
#[derive(Clone, Debug, PartialEq)]
pub enum Document {
    V1 {
        grid: Grid,
        projectors: Vec<ProjectorV1>,
    },
    V2 {
        grid: Grid,
        output: Output,
        projectors: Vec<Projector>,
    },
}

impl Document {
    pub fn version(&self) -> &'static str {
        match self {
            Document::V1 { .. } => SCHEMA_V1,
            Document::V2 { .. } => SCHEMA_V2,
        }
    }

    pub fn grid(&self) -> &Grid {
        match self {
            Document::V1 { grid, .. } | Document::V2 { grid, .. } => grid,
        }
    }

    /// The document as JSON, in the version it was parsed as.
    pub fn to_json(&self) -> serde_json::Value {
        use serde_json::{json, Value};
        let mut m = match serde_json::to_value(self.grid()) {
            Ok(Value::Object(m)) => m,
            // Serialize on a struct of PODs cannot fail; keep the contract total anyway.
            _ => serde_json::Map::new(),
        };
        m.insert("schema".into(), json!(self.version()));
        match self {
            Document::V1 { projectors, .. } => {
                m.insert("projectors".into(), json!(projectors));
            }
            Document::V2 {
                output, projectors, ..
            } => {
                m.insert("output".into(), json!(output));
                m.insert("projectors".into(), json!(projectors));
            }
        }
        Value::Object(m)
    }

    /// `/1` -> `/2`: the same grid and tiles, no projectors (a `/1` projector named a display by
    /// string id and had a `target`; that model has no `/2` equivalent), and the default output.
    /// A `/2` document is already there and is returned unchanged.
    pub fn upgraded(&self) -> Document {
        match self {
            Document::V2 { .. } => self.clone(),
            Document::V1 { grid, .. } => Document::V2 {
                grid: grid.clone(),
                output: Output::default(),
                projectors: Vec::new(),
            },
        }
    }
}

impl Default for Document {
    fn default() -> Self {
        Document::V1 {
            grid: Grid::default(),
            projectors: Vec::new(),
        }
    }
}

impl Default for Grid {
    fn default() -> Self {
        Self {
            auto_grid: true,
            columns: 0,
            rows: 0,
            gap_px: 4,
            margin_px: 8,
            background: "#101014".into(),
            labels: Labels::default(),
            safe_area: false,
            tiles: Vec::new(),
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

impl Default for Output {
    fn default() -> Self {
        Self {
            width: DEFAULT_OUTPUT_W,
            height: DEFAULT_OUTPUT_H,
            fps: DEFAULT_FPS,
            background: None,
        }
    }
}
