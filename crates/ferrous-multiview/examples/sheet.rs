//! The tile-sized picture a live multiview grid draws, and what it costs.
//!
//! `cargo run -p ferrous-multiview --example sheet -- [sheet WxH] [tile width] [tiles] [fit]`
//!
//! Defaults: a 1280x720 sheet, a 320 px tile picture, 9 tiles, `contain`. The sheet is the canvas
//! the grid is laid out in; on the Qt dock that is the 16:9 preview card, not the program canvas
//! (`ui-qt/MultiviewPanel.qml`, `previewCanvas`).
//!
//! The numbers are the ones `docs/archive/wip/perf/MULTIVIEW-DESIGN.md` 3 quotes and
//! `GPU-BUDGET.md` wants before a picture is added: one compose at tile size, the scaled copies
//! (the tiles partition the sheet, so they cost at most one sheet's fill), the read-back bytes and
//! a 3-slot ring at the tile size. Nothing here touches a GPU or the engine.

use ferrous_multiview::config::{Grid, Labels, Tile};
use ferrous_multiview::sheet;

fn usage() -> ! {
    eprintln!(
        "usage: sheet [sheet WxH] [tile width] [tiles] [contain|cover|stretch]\n\
         \x20       defaults: 1280x720 320 9 contain\n\
         \x20       --json            also print the ferrous.multiview.sheet/1 document"
    );
    std::process::exit(2);
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let json = args.iter().any(|a| a == "--json");
    let positional: Vec<&String> = args.iter().filter(|a| !a.starts_with("--")).collect();
    if args.iter().any(|a| a == "--help" || a == "-h") {
        usage();
    }

    let (sheet_w, sheet_h) = match positional.first() {
        Some(spec) => {
            let (w, h) = spec
                .split_once('x')
                .and_then(|(w, h)| Some((w.parse().ok()?, h.parse().ok()?)))
                .unwrap_or_else(|| {
                    eprintln!("sheet: '{spec}' is not WxH");
                    std::process::exit(2)
                });
            (w, h)
        }
        None => (1280, 720),
    };
    let tile_w: u32 = positional
        .get(1)
        .map(|s| s.parse().unwrap_or_else(|_| usage()))
        .unwrap_or(320);
    let tiles: u32 = positional
        .get(2)
        .map(|s| s.parse().unwrap_or_else(|_| usage()))
        .unwrap_or(9);
    let fit = positional.get(3).map(|s| s.as_str()).unwrap_or("contain");

    let cfg = Grid {
        auto_grid: true,
        columns: 0,
        rows: 0,
        gap_px: 4,
        margin_px: 8,
        background: "#101014".into(),
        labels: Labels::default(),
        safe_area: false,
        tiles: (0..tiles)
            .map(|i| Tile {
                index: i,
                scene: Some(format!("Scene {i}")),
                fit: fit.into(),
                ..Tile::default()
            })
            .collect(),
    };

    let planned = match sheet::plan(&cfg, sheet_w, sheet_h, tile_w) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("sheet: {e}");
            std::process::exit(1);
        }
    };
    let cost = planned.cost();
    let fraction = |v: u64| {
        if cost.sheet_pixels == 0 {
            0.0
        } else {
            100.0 * v as f64 / cost.sheet_pixels as f64
        }
    };

    println!(
        "sheet {}x{} | grid {}x{} | {} tiles, fit {fit}",
        planned.sheet_w,
        planned.sheet_h,
        planned.columns,
        planned.rows,
        planned.tiles.len()
    );
    println!(
        "tile picture {}x{} px | one compose {} px ({:.2}% of a sheet pass) | copies {} px ({:.2}%)",
        planned.tile_w,
        planned.tile_h,
        cost.compose_pixels,
        fraction(cost.compose_pixels),
        cost.copy_pixels,
        fraction(cost.copy_pixels)
    );
    println!(
        "read-back {} B/frame (row {} B) | 3-slot ring at tile size {} B ({:.2} MiB)",
        cost.readback_bytes,
        cost.readback_row_bytes,
        cost.ring_vram_bytes,
        cost.ring_vram_bytes as f64 / (1024.0 * 1024.0)
    );
    println!();
    for t in &planned.tiles {
        println!(
            "  tile {:<2} {:<9} dest {:>4},{:<4} {:>4}x{:<4} uv {:.3},{:.3}..{:.3},{:.3}  {}",
            t.index + 1,
            t.fit,
            t.dest.x,
            t.dest.y,
            t.dest.width,
            t.dest.height,
            t.uv[0],
            t.uv[1],
            t.uv[2],
            t.uv[3],
            t.label_text.as_deref().unwrap_or(""),
        );
    }
    for w in &planned.warnings {
        println!("  warning: {}", w["message"].as_str().unwrap_or(""));
    }
    if json {
        println!();
        println!(
            "{}",
            serde_json::to_string_pretty(&planned.to_json()).unwrap_or_default()
        );
    }
    println!();
    println!("{}", planned.summary());
}
