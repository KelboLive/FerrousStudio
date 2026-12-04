//! Grid selection and spacing. Integer math only, so every platform gets the same rectangles.
//!
//! **Minimum tile.** Tiles are laid out at 64 x 36 px or larger when the canvas allows it. When the
//! requested spacing would make them smaller, `gap_px` is scaled down first (the largest gap that
//! still gives minimum tiles, down to 0), then `margin_px` the same way. Only when tiles are still
//! below the minimum at gap 0 and margin 0 do they shrink further (never below 1 px: canvases under
//! 64 x 36 are refused), and the geometry carries a `below_minimum_tile` warning.
//!
//! **Auto grid.** For `cells` tiles (the larger of the tile count and the highest index + 1) every
//! `columns` in 1..=6 is tried with the fewest rows that hold them (rows <= 6). Candidates are
//! ranked by, in order:
//! 1. tile size: readable (>= 160 x 90) before merely minimum (>= 64 x 36) before smaller;
//! 2. the lowest cost `|ln(tile_aspect / (16/9))| + 0.12 x empty_cells` (in millionths);
//! 3. more columns (side by side beats stacked) on an exact tie.
//!
//! The scenes are 16:9-ish pictures, so "closest to 16:9" is the squarest grid for a landscape
//! canvas and stacks rows on a portrait one; the empty-cell term stops a grid that leaves a third
//! of its cells blank from winning on aspect alone. Zero or one tile gives a 1 x 1 grid.

use crate::config::{Config, Tile, MAX_GRID};

pub(crate) const MIN_TILE_W: i64 = 64;
pub(crate) const MIN_TILE_H: i64 = 36;
pub(crate) const READABLE_W: i64 = 160;
pub(crate) const READABLE_H: i64 = 90;

#[derive(Clone, Debug, PartialEq)]
pub struct Layout {
    pub columns: u32,
    pub rows: u32,
    pub tile_w: i64,
    pub tile_h: i64,
    /// Effective spacing after scaling down.
    pub gap: i64,
    pub margin: i64,
    pub requested_gap: i64,
    pub requested_margin: i64,
    pub below_minimum: bool,
    pub auto: bool,
    /// Top-left of the grid (the leftover pixels are split evenly, so the grid is centred).
    pub x0: i64,
    pub y0: i64,
}

/// Cells the grid must hold: the tile count, or one past the highest index when indices are sparse.
pub fn cells_needed(tiles: &[Tile]) -> u32 {
    let highest = tiles.iter().map(|t| t.index + 1).max().unwrap_or(0);
    highest.max(tiles.len() as u32)
}

fn dims(cols: u32, rows: u32, cw: i64, ch: i64, gap: i64, margin: i64) -> (i64, i64) {
    let tw = (cw - 2 * margin - (i64::from(cols) - 1) * gap).div_euclid(i64::from(cols));
    let th = (ch - 2 * margin - (i64::from(rows) - 1) * gap).div_euclid(i64::from(rows));
    (tw, th)
}

/// Scales gap, then margin, down until tiles reach the minimum. Returns
/// `(gap, margin, tile_w, tile_h, below_minimum)`.
fn spacing(
    cols: u32,
    rows: u32,
    cw: i64,
    ch: i64,
    gap: i64,
    margin: i64,
) -> (i64, i64, i64, i64, bool) {
    let ok = |g: i64, m: i64| {
        let (tw, th) = dims(cols, rows, cw, ch, g, m);
        tw >= MIN_TILE_W && th >= MIN_TILE_H
    };
    let done = |g: i64, m: i64, below: bool| {
        let (tw, th) = dims(cols, rows, cw, ch, g, m);
        (g, m, tw.max(1), th.max(1), below)
    };
    if ok(gap, margin) {
        return done(gap, margin, false);
    }
    for g in (0..gap).rev() {
        if ok(g, margin) {
            return done(g, margin, false);
        }
    }
    for m in (0..margin).rev() {
        if ok(0, m) {
            return done(0, m, false);
        }
    }
    done(0, 0, true)
}

/// Weight of one empty cell in the auto-grid cost, in the same units as `|ln(aspect ratio)|`.
const EMPTY_CELL_COST: f64 = 0.12;

fn candidate_key(
    cols: u32,
    rows: u32,
    cells: u32,
    t: (i64, i64, i64, i64, bool),
) -> (u8, i64, i64) {
    let (_, _, tw, th, below) = t;
    let tier = if tw >= READABLE_W && th >= READABLE_H {
        0
    } else if !below {
        1
    } else {
        2
    };
    let aspect = tw as f64 / th as f64;
    let empty = f64::from(cols * rows - cells);
    let cost = (aspect / (16.0 / 9.0)).ln().abs() + EMPTY_CELL_COST * empty;
    (tier, (cost * 1_000_000.0).round() as i64, -i64::from(cols))
}

/// The auto-grid choice for `cells` tiles on a `cw` x `ch` canvas.
pub fn auto_grid(cells: u32, cw: i64, ch: i64, gap: i64, margin: i64) -> (u32, u32) {
    if cells <= 1 {
        return (1, 1);
    }
    let mut best: Option<((u8, i64, i64), u32, u32)> = None;
    for cols in 1..=MAX_GRID.min(cells) {
        let rows = cells.div_ceil(cols);
        if rows > MAX_GRID {
            continue;
        }
        let key = candidate_key(cols, rows, cells, spacing(cols, rows, cw, ch, gap, margin));
        if best.as_ref().is_none_or(|(k, _, _)| key < *k) {
            best = Some((key, cols, rows));
        }
    }
    best.map(|(_, c, r)| (c, r)).unwrap_or((MAX_GRID, MAX_GRID))
}

/// Lays the grid out for `cfg` on a canvas (already range-checked by the caller).
pub fn plan(cfg: &Config, cw: u32, ch: u32) -> Layout {
    let (cw, ch) = (i64::from(cw), i64::from(ch));
    let cells = cells_needed(&cfg.tiles);
    let (rg, rm) = (i64::from(cfg.gap_px), i64::from(cfg.margin_px));
    let manual = !cfg.auto_grid && (cfg.columns > 0 || cfg.rows > 0);
    let (columns, rows) = if !manual {
        auto_grid(cells, cw, ch, rg, rm)
    } else if cfg.columns > 0 && cfg.rows > 0 {
        (cfg.columns, cfg.rows)
    } else if cfg.columns > 0 {
        (
            cfg.columns,
            cells.max(1).div_ceil(cfg.columns).clamp(1, MAX_GRID),
        )
    } else {
        (cells.max(1).div_ceil(cfg.rows).clamp(1, MAX_GRID), cfg.rows)
    };
    let (gap, margin, tile_w, tile_h, below_minimum) = spacing(columns, rows, cw, ch, rg, rm);
    let grid_w = i64::from(columns) * tile_w + (i64::from(columns) - 1) * gap;
    let grid_h = i64::from(rows) * tile_h + (i64::from(rows) - 1) * gap;
    Layout {
        columns,
        rows,
        tile_w,
        tile_h,
        gap,
        margin,
        requested_gap: rg,
        requested_margin: rm,
        below_minimum,
        auto: !manual,
        x0: margin + (cw - 2 * margin - grid_w) / 2,
        y0: margin + (ch - 2 * margin - grid_h) / 2,
    }
}
