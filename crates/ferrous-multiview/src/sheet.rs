//! The tile-sized picture a live grid draws, and what it costs.
//!
//! **Tier (a) of `docs/archive/wip/perf/MULTIVIEW-DESIGN.md`.** The engine composes one picture of the
//! programme scene at a *tile* size (320x180 by default) and the grid draws that one picture into
//! every tile with the geometry's `dest_rect`/`uv`. This module is the contract between the engine
//! (which makes the picture), the shell (which places it) and the budget review (which needs the
//! integer pixel/byte arithmetic before a pixel changes).
//!
//! **What it does not do.** It does not compute a cell, a gap, a margin, a fit or a safe area. The
//! rectangles come from [`crate::geometry::compute`] unchanged — `DESIGN-PROJECTOR.md` 4.2: the
//! renderer must not grow a second grid implementation. All this adds is (1) the tile picture's
//! size, derived from the sheet's aspect so the picture is a scaled copy of the canvas rather than
//! a crop, and (2) the cost block.
//!
//! **Why a tile picture at all.** A 1080p texture drawn into a 190 px tile is a 10:1 minification
//! with no mip chain; the existing `PreviewPass` area-averages up to 4x4 taps
//! (`ferrous-render/src/gpu.rs`), which is right for a 4x reduction and not for a 10x one. So the
//! picture is made at roughly the size it is shown at, once, and sampled per tile.
//!
//! All rectangles are integer pixels, origin top-left. The document is deterministic: the same
//! config and sizes always produce the same bytes.

use serde_json::{json, Value};

use crate::config::{Grid, MAX_CANVAS, MIN_CANVAS_H, MIN_CANVAS_W};
use crate::geometry;

pub const SCHEMA: &str = "ferrous.multiview.sheet/1";

/// Smallest tile picture this module will describe. Below this the grid is a chart, not a preview.
pub const MIN_TILE_W: u32 = 16;
/// Largest tile picture. A tile picture is a *tile*, not an output; 4096 is the sanity bound, not
/// a target.
pub const MAX_TILE_W: u32 = 4096;

/// Slots in a published ring (`SharedCanvasRing`, `ferrous-render/src/gpu.rs`): 3 x RGBA8/BGRA8 at
/// the picture size. Used only for the VRAM line of the cost block.
pub const RING_SLOTS: u64 = 3;

/// The GPU copy alignment (`wgpu::COPY_BYTES_PER_ROW_ALIGNMENT`): a read-back row is padded to it.
pub const READBACK_ROW_ALIGN: u64 = 256;

/// Why a sheet could not be described. The FFI maps these onto `E_RANGE`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SheetError {
    /// The sheet (canvas) size is outside the geometry limits.
    Canvas { width: u32, height: u32 },
    /// The requested tile width is outside [`MIN_TILE_W`]..=[`MAX_TILE_W`].
    TileWidth { width: u32 },
    /// The tile width is legal but the sheet is so tall that the derived height is unusable.
    TileHeight { height: u32 },
}

impl std::fmt::Display for SheetError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SheetError::Canvas { width, height } => write!(
                f,
                "sheet {width}x{height} is outside {MIN_CANVAS_W}x{MIN_CANVAS_H} to \
                 {MAX_CANVAS}x{MAX_CANVAS}"
            ),
            SheetError::TileWidth { width } => write!(
                f,
                "tile width {width} is outside {MIN_TILE_W} to {MAX_TILE_W}"
            ),
            SheetError::TileHeight { height } => {
                write!(f, "the derived tile height {height} is unusable")
            }
        }
    }
}

impl std::error::Error for SheetError {}

/// One tile's placement: where the tile picture goes, and which part of it is visible.
#[derive(Clone, Debug, PartialEq)]
pub struct SheetTile {
    pub index: u32,
    pub fit: String,
    pub scene: Option<String>,
    pub label_text: Option<String>,
    /// Rectangle inside the sheet, from the geometry (already clipped to the tile for `cover`).
    pub dest: Rect,
    /// Source crop in the tile picture, `[u0, v0, u1, v1]`, from the geometry's `uv`.
    pub uv: [f64; 4],
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Rect {
    pub x: i64,
    pub y: i64,
    pub width: i64,
    pub height: i64,
}

impl Rect {
    pub fn pixels(self) -> u64 {
        (self.width.max(0) as u64) * (self.height.max(0) as u64)
    }
}

/// The integer arithmetic `GPU-BUDGET.md` asks for before a picture is added.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SheetCost {
    /// Pixels one compose of the tile picture writes (`tile_w x tile_h`).
    pub compose_pixels: u64,
    /// Pixels the grid draws: the sum of every tile's `dest_rect`, i.e. the scaled copies.
    pub copy_pixels: u64,
    /// Pixels one full sheet pass would write (`sheet_w x sheet_h`), the reference the fractions
    /// are against. The copies cannot exceed it: the tiles partition the sheet.
    pub sheet_pixels: u64,
    /// Bytes a CPU read-back of the tile picture needs, with the 256-byte row alignment.
    pub readback_bytes: u64,
    /// The padded row width that read-back uses.
    pub readback_row_bytes: u64,
    /// A 3-slot ring of the tile picture (only if it is published as a shared texture).
    pub ring_vram_bytes: u64,
}

/// A described sheet: the tile picture, the sheet, and one draw per tile.
#[derive(Clone, Debug, PartialEq)]
pub struct Sheet {
    pub tile_w: u32,
    pub tile_h: u32,
    pub sheet_w: u32,
    pub sheet_h: u32,
    pub columns: u32,
    pub rows: u32,
    pub tiles: Vec<SheetTile>,
    pub empty_cells: Vec<Value>,
    pub warnings: Vec<Value>,
}

fn div_round(n: u64, d: u64) -> u64 {
    (n + d / 2) / d
}

fn even(n: u32) -> u32 {
    n & !1
}

fn round6(v: f64) -> f64 {
    (v * 1_000_000.0).round() / 1_000_000.0
}

/// The tile picture's height for a tile width: the sheet's aspect, rounded to an even number so a
/// BGRA8 row and a 4:2:0 chroma plane both divide evenly.
pub fn tile_height(tile_w: u32, sheet_w: u32, sheet_h: u32) -> u32 {
    if sheet_w == 0 || sheet_h == 0 {
        return 0;
    }
    let h = div_round(u64::from(tile_w) * u64::from(sheet_h), u64::from(sheet_w));
    even(u32::try_from(h.min(u64::from(u32::MAX))).unwrap_or(u32::MAX)).max(2)
}

impl Sheet {
    pub fn cost(&self) -> SheetCost {
        let compose_pixels = u64::from(self.tile_w) * u64::from(self.tile_h);
        let copy_pixels = self.tiles.iter().map(|t| t.dest.pixels()).sum();
        let sheet_pixels = u64::from(self.sheet_w) * u64::from(self.sheet_h);
        let row = u64::from(self.tile_w) * 4;
        let readback_row_bytes = row.div_ceil(READBACK_ROW_ALIGN) * READBACK_ROW_ALIGN;
        SheetCost {
            compose_pixels,
            copy_pixels,
            sheet_pixels,
            readback_bytes: readback_row_bytes * u64::from(self.tile_h),
            readback_row_bytes,
            ring_vram_bytes: RING_SLOTS * compose_pixels * 4,
        }
    }

    /// One line for a log or a bench row: what the tier costs, in the units the budget uses.
    pub fn summary(&self) -> String {
        let c = self.cost();
        let frac = |v: u64| {
            if c.sheet_pixels == 0 {
                0.0
            } else {
                v as f64 / c.sheet_pixels as f64
            }
        };
        format!(
            "tile {}x{} px, sheet {}x{} ({} tiles) | compose {} px ({:.2}% of a sheet), \
             copies {} px ({:.2}%), read-back {} B, ring {} B",
            self.tile_w,
            self.tile_h,
            self.sheet_w,
            self.sheet_h,
            self.tiles.len(),
            c.compose_pixels,
            frac(c.compose_pixels) * 100.0,
            c.copy_pixels,
            frac(c.copy_pixels) * 100.0,
            c.readback_bytes,
            c.ring_vram_bytes,
        )
    }

    /// The `ferrous.multiview.sheet/1` document.
    pub fn to_json(&self) -> Value {
        let cost = self.cost();
        let frac = |v: u64| {
            if cost.sheet_pixels == 0 {
                0.0
            } else {
                round6(v as f64 / cost.sheet_pixels as f64)
            }
        };
        let tiles: Vec<Value> = self
            .tiles
            .iter()
            .map(|t| {
                json!({
                    "index": t.index,
                    "scene": t.scene,
                    "fit": t.fit,
                    "label_text": t.label_text,
                    "dest_rect": {
                        "x": t.dest.x,
                        "y": t.dest.y,
                        "width": t.dest.width,
                        "height": t.dest.height,
                    },
                    "uv": { "u0": t.uv[0], "v0": t.uv[1], "u1": t.uv[2], "v1": t.uv[3] },
                })
            })
            .collect();
        json!({
            "schema": SCHEMA,
            "tile": { "width": self.tile_w, "height": self.tile_h },
            "sheet": { "width": self.sheet_w, "height": self.sheet_h },
            "grid": {
                "columns": self.columns,
                "rows": self.rows,
            },
            "tiles": tiles,
            "empty_cells": self.empty_cells,
            "cost": {
                "composePixels": cost.compose_pixels,
                "copyPixels": cost.copy_pixels,
                "sheetPixels": cost.sheet_pixels,
                "composeFractionOfSheet": frac(cost.compose_pixels),
                "copyFractionOfSheet": frac(cost.copy_pixels),
                "readbackBytes": cost.readback_bytes,
                "readbackRowBytes": cost.readback_row_bytes,
                "ringVramBytes": cost.ring_vram_bytes,
            },
            "warnings": self.warnings,
        })
    }
}

/// Describes the tile picture and every tile's placement for `cfg` on a `sheet_w` x `sheet_h`
/// sheet, with the picture `tile_w` pixels wide (its height follows the sheet's aspect).
pub fn plan(cfg: &Grid, sheet_w: u32, sheet_h: u32, tile_w: u32) -> Result<Sheet, SheetError> {
    if !(MIN_CANVAS_W..=MAX_CANVAS).contains(&sheet_w)
        || !(MIN_CANVAS_H..=MAX_CANVAS).contains(&sheet_h)
    {
        return Err(SheetError::Canvas {
            width: sheet_w,
            height: sheet_h,
        });
    }
    if !(MIN_TILE_W..=MAX_TILE_W).contains(&tile_w) {
        return Err(SheetError::TileWidth { width: tile_w });
    }
    let tile_w = even(tile_w).max(MIN_TILE_W);
    let tile_h = tile_height(tile_w, sheet_w, sheet_h);
    if !(2..=MAX_CANVAS).contains(&tile_h) {
        return Err(SheetError::TileHeight { height: tile_h });
    }

    // The one geometry implementation: the panel preview, the projector and this sheet all read
    // the same integer rectangles.
    let geom = geometry::compute(cfg, sheet_w, sheet_h);
    let columns = geom["grid"]["columns"].as_u64().unwrap_or(1) as u32;
    let rows = geom["grid"]["rows"].as_u64().unwrap_or(1) as u32;

    let mut tiles = Vec::new();
    if let Some(list) = geom["tiles"].as_array() {
        for t in list {
            let rect = &t["dest_rect"];
            let (x, y) = (rect["x"].as_i64(), rect["y"].as_i64());
            let (w, h) = (rect["width"].as_i64(), rect["height"].as_i64());
            let (Some(x), Some(y), Some(w), Some(h)) = (x, y, w, h) else {
                continue;
            };
            let uv = &t["uv"];
            let num = |k: &str| uv[k].as_f64();
            let (Some(u0), Some(v0), Some(u1), Some(v1)) =
                (num("u0"), num("v0"), num("u1"), num("v1"))
            else {
                continue;
            };
            tiles.push(SheetTile {
                index: t["index"].as_u64().unwrap_or(0) as u32,
                fit: t["fit"].as_str().unwrap_or("contain").to_string(),
                scene: t["scene"].as_str().map(str::to_string),
                label_text: t["label_text"].as_str().map(str::to_string),
                dest: Rect {
                    x,
                    y,
                    width: w,
                    height: h,
                },
                uv: [u0, v0, u1, v1],
            });
        }
    }

    Ok(Sheet {
        tile_w,
        tile_h,
        sheet_w,
        sheet_h,
        columns,
        rows,
        tiles,
        empty_cells: geom["empty_cells"].as_array().cloned().unwrap_or_default(),
        warnings: geom["warnings"].as_array().cloned().unwrap_or_default(),
    })
}

/// [`plan`] as the `ferrous.multiview.sheet/1` document.
pub fn compute(cfg: &Grid, sheet_w: u32, sheet_h: u32, tile_w: u32) -> Result<Value, SheetError> {
    Ok(plan(cfg, sheet_w, sheet_h, tile_w)?.to_json())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{Tile, MAX_TILES};

    fn grid_with(n: u32, fit: &str, auto: bool) -> Grid {
        Grid {
            auto_grid: auto,
            columns: 0,
            rows: 0,
            gap_px: 4,
            margin_px: 8,
            background: "#101014".into(),
            labels: crate::config::Labels::default(),
            safe_area: false,
            tiles: (0..n)
                .map(|i| Tile {
                    index: i,
                    scene: Some(format!("Scene {i}")),
                    fit: fit.into(),
                    ..Tile::default()
                })
                .collect(),
        }
    }

    #[test]
    fn tile_height_follows_the_sheet_aspect_and_stays_even() {
        assert_eq!(tile_height(320, 1920, 1080), 180);
        assert_eq!(tile_height(320, 1280, 720), 180);
        assert_eq!(tile_height(320, 1080, 1920), 568);
        assert_eq!(tile_height(16, 64, 36), 8); // 9 -> 8 (even)
        assert_eq!(tile_height(320, 0, 720), 0);
    }

    #[test]
    fn the_draws_are_the_geometrys_rectangles_unchanged() {
        for fit in ["contain", "cover", "stretch"] {
            let cfg = grid_with(9, fit, false);
            let sheet = plan(&cfg, 600, 338, 320).unwrap();
            let geom = geometry::compute(&cfg, 600, 338);
            assert_eq!(sheet.tiles.len(), 9, "{fit}");
            for (i, t) in sheet.tiles.iter().enumerate() {
                let g = &geom["tiles"][i];
                assert_eq!(t.index, i as u32);
                assert_eq!(t.dest.x, g["dest_rect"]["x"].as_i64().unwrap());
                assert_eq!(t.dest.y, g["dest_rect"]["y"].as_i64().unwrap());
                assert_eq!(t.dest.width, g["dest_rect"]["width"].as_i64().unwrap());
                assert_eq!(t.dest.height, g["dest_rect"]["height"].as_i64().unwrap());
                assert_eq!(t.uv[0], g["uv"]["u0"].as_f64().unwrap());
                assert_eq!(t.uv[1], g["uv"]["v0"].as_f64().unwrap());
                assert_eq!(t.uv[2], g["uv"]["u1"].as_f64().unwrap());
                assert_eq!(t.uv[3], g["uv"]["v1"].as_f64().unwrap());
            }
        }
    }

    #[test]
    fn the_tiles_partition_the_sheet_so_the_copies_cost_at_most_one_sheet() {
        for (sheet, tile_w) in [
            ((1280u32, 720u32), 320u32),
            ((1920, 1080), 320),
            ((600, 338), 320),
        ] {
            for n in [1u32, 2, 3, 4, 5, 9, 16] {
                let cfg = grid_with(n, "contain", true);
                let s = plan(&cfg, sheet.0, sheet.1, tile_w).unwrap();
                let c = s.cost();
                assert!(
                    c.copy_pixels > 0 && c.copy_pixels <= c.sheet_pixels,
                    "{n} tiles on {sheet:?}: {} copies of {} sheet px",
                    c.copy_pixels,
                    c.sheet_pixels
                );
                for t in &s.tiles {
                    assert!(t.dest.x >= 0 && t.dest.y >= 0);
                    assert!(t.dest.x + t.dest.width <= i64::from(sheet.0));
                    assert!(t.dest.y + t.dest.height <= i64::from(sheet.1));
                }
                assert_eq!(c.compose_pixels, u64::from(s.tile_w) * u64::from(s.tile_h));
                assert_eq!(c.ring_vram_bytes, 3 * c.compose_pixels * 4);
                assert_eq!(c.readback_bytes, c.readback_row_bytes * u64::from(s.tile_h));
            }
        }
    }

    #[test]
    fn the_cost_matches_the_design_document_numbers() {
        // docs/archive/wip/perf/MULTIVIEW-DESIGN.md 3 and 7: 320x180 on a 1280x720 sheet.
        let cfg = grid_with(9, "contain", true);
        let s = plan(&cfg, 1280, 720, 320).unwrap();
        let c = s.cost();
        assert_eq!((s.tile_w, s.tile_h), (320, 180));
        assert_eq!(c.compose_pixels, 57_600);
        assert_eq!(c.sheet_pixels, 921_600);
        assert_eq!(c.compose_pixels * 16, c.sheet_pixels); // exactly 6.25 % of one sheet pass
        assert_eq!(c.readback_row_bytes, 1280); // 320 x 4 is already 256-aligned
        assert_eq!(c.readback_bytes, 230_400);
        assert_eq!(c.ring_vram_bytes, 691_200);
        let json = s.to_json();
        assert_eq!(json["cost"]["composeFractionOfSheet"], json!(0.0625));
        assert_eq!(json["cost"]["composePixels"], json!(57_600));
    }

    #[test]
    fn a_bigger_tile_picture_costs_quadratically_more() {
        let cfg = grid_with(4, "contain", false);
        let a = plan(&cfg, 1280, 720, 160).unwrap().cost();
        let b = plan(&cfg, 1280, 720, 320).unwrap().cost();
        assert_eq!(b.compose_pixels, a.compose_pixels * 4);
        assert_eq!(b.ring_vram_bytes, a.ring_vram_bytes * 4);
        assert_eq!(b.copy_pixels, a.copy_pixels); // the placement does not change
    }

    #[test]
    fn range_errors_name_the_limit() {
        let cfg = grid_with(2, "contain", true);
        for (w, h) in [(0, 0), (63, 36), (64, 35), (16385, 1080), (1920, 16385)] {
            assert_eq!(
                plan(&cfg, w, h, 320).unwrap_err(),
                SheetError::Canvas {
                    width: w,
                    height: h
                },
                "{w}x{h}"
            );
        }
        assert_eq!(
            plan(&cfg, 1280, 720, MIN_TILE_W - 1).unwrap_err(),
            SheetError::TileWidth {
                width: MIN_TILE_W - 1
            }
        );
        assert_eq!(
            plan(&cfg, 1280, 720, MAX_TILE_W + 1).unwrap_err(),
            SheetError::TileWidth {
                width: MAX_TILE_W + 1
            }
        );
        assert!(plan(&cfg, 64, 36, 16).is_ok());
        assert!(plan(&cfg, 16384, 16384, MAX_TILE_W).is_ok());
    }

    #[test]
    fn an_empty_grid_is_described_not_refused() {
        let cfg = grid_with(0, "contain", true);
        let s = plan(&cfg, 600, 338, 320).unwrap();
        assert!(s.tiles.is_empty());
        assert_eq!(s.cost().copy_pixels, 0);
        assert_eq!(s.cost().compose_pixels, 320 * 180);
        assert_eq!(s.to_json()["schema"], json!(SCHEMA));
    }

    #[test]
    fn the_document_is_deterministic_and_bounded_by_the_config() {
        let cfg = grid_with(MAX_TILES, "contain", false);
        let a = plan(&cfg, 1920, 1080, 320).unwrap().to_json();
        let b = plan(&cfg, 1920, 1080, 320).unwrap().to_json();
        assert_eq!(a.to_string(), b.to_string());
        assert_eq!(a["tiles"].as_array().unwrap().len(), MAX_TILES as usize);
        assert!(
            a["cost"]["copyPixels"].as_u64().unwrap() <= a["cost"]["sheetPixels"].as_u64().unwrap()
        );
    }
}
