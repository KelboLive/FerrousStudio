//! Tile rectangles, fit rectangles, labels and safe areas for a `ferrous.multiview/1` config.
//!
//! **Scope.** This is UI and auxiliary-render geometry only. It does not reimplement the
//! compositor's transform math (`ferrous_core::scene::Transform`): the scene shown in a tile is
//! composed by the engine at the base canvas size and this module only says where, and how scaled,
//! that finished picture goes in the tile. Because a tile shows a scene composed at the canvas size,
//! the source aspect is `canvas_width : canvas_height`.
//!
//! All rectangles are integer pixels, `{x, y, width, height}`, origin top-left, in canvas pixels.

use serde_json::{json, Value};

use crate::config::{Config, Tile};
use crate::grid::{self, Layout};

/// Safe-area inset: 5% of each dimension on every side (broadcast "title safe"), 0 under 20 px.
pub(crate) const SAFE_INSET_PERCENT: i64 = 5;
pub(crate) const LABEL_MIN_H: i64 = 12;
pub(crate) const LABEL_MAX_H: i64 = 28;
pub(crate) const LABEL_PAD: i64 = 4;
const LABEL_TEXT_PAD: i64 = 6;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rect {
    pub x: i64,
    pub y: i64,
    pub w: i64,
    pub h: i64,
}

impl Rect {
    fn json(self) -> Value {
        json!({ "x": self.x, "y": self.y, "width": self.w, "height": self.h })
    }

    fn intersect(self, o: Rect) -> Rect {
        let x0 = self.x.max(o.x);
        let y0 = self.y.max(o.y);
        let x1 = (self.x + self.w).min(o.x + o.w);
        let y1 = (self.y + self.h).min(o.y + o.h);
        Rect {
            x: x0,
            y: y0,
            w: (x1 - x0).max(0),
            h: (y1 - y0).max(0),
        }
    }
}

fn div_round(n: i64, d: i64) -> i64 {
    (n + d / 2) / d
}

fn div_ceil(n: i64, d: i64) -> i64 {
    (n + d - 1) / d
}

fn round6(v: f64) -> f64 {
    (v * 1_000_000.0).round() / 1_000_000.0
}

fn inset(len: i64) -> i64 {
    if len >= 20 {
        div_round(len * SAFE_INSET_PERCENT, 100)
    } else {
        0
    }
}

pub fn safe_rect(r: Rect) -> Rect {
    let (ix, iy) = (inset(r.w), inset(r.h));
    Rect {
        x: r.x + ix,
        y: r.y + iy,
        w: r.w - 2 * ix,
        h: r.h - 2 * iy,
    }
}

/// `contain`: the whole picture, centred, with bars. The limiting side is exact and the other is the
/// exact value rounded to the nearest pixel (error <= 0.5 px).
fn contain(tile: Rect, cw: i64, ch: i64) -> Rect {
    let (w, h) = if tile.w * ch <= tile.h * cw {
        (tile.w, div_round(tile.w * ch, cw).clamp(1, tile.h))
    } else {
        (div_round(tile.h * cw, ch).clamp(1, tile.w), tile.h)
    };
    Rect {
        x: tile.x + (tile.w - w) / 2,
        y: tile.y + (tile.h - h) / 2,
        w,
        h,
    }
}

/// `cover`: the picture scaled until it fills the tile on both axes, centred; it overflows the tile
/// on one axis and the renderer clips to the tile. The limiting side is exact, the other is rounded
/// up (error < 1 px) so the tile is always fully covered.
fn cover(tile: Rect, cw: i64, ch: i64) -> Rect {
    let (w, h) = if tile.w * ch >= tile.h * cw {
        (tile.w, div_ceil(tile.w * ch, cw))
    } else {
        (div_ceil(tile.h * cw, ch), tile.h)
    };
    Rect {
        x: tile.x - (w - tile.w) / 2,
        y: tile.y - (h - tile.h) / 2,
        w,
        h,
    }
}

/// Shortens `text` to `max` characters, ending in `…` (one character) when it was cut. Counts
/// Unicode scalar values, and control characters become spaces.
pub fn truncate_label(text: &str, max: usize) -> String {
    let clean: Vec<char> = text
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    if clean.len() <= max {
        return clean.into_iter().collect();
    }
    let keep = max.saturating_sub(1);
    let mut s: String = clean[..keep].iter().collect();
    s.push('…');
    s
}

fn label_text(cfg: &Config, t: &Tile) -> String {
    let source = match t.label_override.as_deref().map(str::trim) {
        Some(o) if !o.is_empty() => o,
        _ => t.scene.as_deref().unwrap_or("").trim(),
    };
    truncate_label(source, cfg.labels.max_chars as usize)
}

/// A label box anchored in the chosen corner of `base` (the tile, or its safe rect).
fn label_rect(base: Rect, text_chars: i64, tile_h: i64, position: &str) -> Rect {
    let pad = if base.w >= 10 && base.h >= 10 {
        LABEL_PAD
    } else {
        0
    };
    let bar = (tile_h / 8).clamp(LABEL_MIN_H, LABEL_MAX_H);
    let h = bar.min(base.h - 2 * pad).max(1);
    let glyph = div_ceil(bar * 11, 20);
    let w = (text_chars * glyph + 2 * LABEL_TEXT_PAD)
        .min(base.w - 2 * pad)
        .max(1);
    let x = if position.ends_with("left") {
        base.x + pad
    } else {
        base.x + base.w - pad - w
    };
    let y = if position.starts_with("top") {
        base.y + pad
    } else {
        base.y + base.h - pad - h
    };
    Rect { x, y, w, h }
}

pub fn compute(cfg: &Config, cw: u32, ch: u32) -> Value {
    let layout = grid::plan(cfg, cw, ch);
    let (canvas_w, canvas_h) = (i64::from(cw), i64::from(ch));
    let cell_rect = |index: u32| -> Rect {
        let col = i64::from(index % layout.columns);
        let row = i64::from(index / layout.columns);
        Rect {
            x: layout.x0 + col * (layout.tile_w + layout.gap),
            y: layout.y0 + row * (layout.tile_h + layout.gap),
            w: layout.tile_w,
            h: layout.tile_h,
        }
    };

    let mut ordered: Vec<&Tile> = cfg.tiles.iter().collect();
    ordered.sort_by_key(|t| t.index);
    let used: std::collections::BTreeSet<u32> = ordered.iter().map(|t| t.index).collect();

    let tiles: Vec<Value> = ordered
        .iter()
        .map(|t| tile_json(cfg, t, cell_rect(t.index), canvas_w, canvas_h))
        .collect();
    let empty: Vec<Value> = (0..layout.columns * layout.rows)
        .filter(|i| !used.contains(i))
        .map(|i| {
            let r = cell_rect(i);
            json!({ "index": i, "x": r.x, "y": r.y, "width": r.w, "height": r.h })
        })
        .collect();

    let canvas_rect = Rect {
        x: 0,
        y: 0,
        w: canvas_w,
        h: canvas_h,
    };
    json!({
        "schema": "ferrous.multiview.geometry/1",
        "canvas": { "width": cw, "height": ch },
        "background": cfg.background,
        "grid": grid_json(&layout),
        "safe_area": { "enabled": cfg.safe_area, "rect": safe_rect(canvas_rect).json() },
        "tiles": tiles,
        "empty_cells": empty,
        "warnings": warnings(&layout),
    })
}

fn grid_json(l: &Layout) -> Value {
    json!({
        "columns": l.columns,
        "rows": l.rows,
        "tile_width": l.tile_w,
        "tile_height": l.tile_h,
        "gap": l.gap,
        "margin": l.margin,
        "requested_gap": l.requested_gap,
        "requested_margin": l.requested_margin,
        "auto": l.auto,
    })
}

fn warnings(l: &Layout) -> Vec<Value> {
    let mut w = Vec::new();
    if l.gap < l.requested_gap {
        w.push(json!({
            "code": "gap_reduced",
            "message": format!("gap_px {} was reduced to {} to keep tiles at least 64 x 36", l.requested_gap, l.gap),
        }));
    }
    if l.margin < l.requested_margin {
        w.push(json!({
            "code": "margin_reduced",
            "message": format!("margin_px {} was reduced to {} to keep tiles at least 64 x 36", l.requested_margin, l.margin),
        }));
    }
    if l.below_minimum {
        w.push(json!({
            "code": "below_minimum_tile",
            "message": format!("tiles are {} x {}, below the 64 x 36 minimum, even with no gap or margin", l.tile_w, l.tile_h),
        }));
    }
    w
}

fn tile_json(cfg: &Config, t: &Tile, tile: Rect, cw: i64, ch: i64) -> Value {
    let source = match t.fit.as_str() {
        "cover" => cover(tile, cw, ch),
        "stretch" => tile,
        _ => contain(tile, cw, ch),
    };
    let dest = source.intersect(tile);
    let uv = json!({
        "u0": round6((dest.x - source.x) as f64 / source.w as f64),
        "v0": round6((dest.y - source.y) as f64 / source.h as f64),
        "u1": round6((dest.x + dest.w - source.x) as f64 / source.w as f64),
        "v1": round6((dest.y + dest.h - source.y) as f64 / source.h as f64),
    });
    let safe = safe_rect(tile);
    let (text, rect) = if cfg.labels.enabled {
        let text = label_text(cfg, t);
        let base = if cfg.safe_area { safe } else { tile };
        let r = label_rect(
            base,
            text.chars().count() as i64,
            tile.h,
            &cfg.labels.position,
        );
        (json!(text), r.json())
    } else {
        (Value::Null, Value::Null)
    };
    json!({
        "index": t.index,
        "scene": t.scene,
        "fit": t.fit,
        "muted": t.muted,
        "x": tile.x,
        "y": tile.y,
        "width": tile.w,
        "height": tile.h,
        "source_rect": source.json(),
        "dest_rect": dest.json(),
        "uv": uv,
        "safe_rect": safe.json(),
        "label_text": text,
        "label_rect": rect,
    })
}
