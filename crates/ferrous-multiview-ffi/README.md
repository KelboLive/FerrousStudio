# ferrous-multiview-ffi

The **configuration and geometry** of the multiview grid and projector targets. C ABI
(`cdylib` + `staticlib` + `rlib`), header `include/ferrous_multiview.h`.

Pure data and integer math: no GPU, no engine, no window system, and not even `ferrous-core`, so it builds
and tests on Linux. It is the contract the Qt multiview/projector panels use now and the P1-6 auxiliary
renderer will use later.

> **Scope.** This computes **UI and auxiliary-render geometry only**. It does *not* reimplement the
> compositor's transform math (`ferrous_core::scene::Transform`, `fit_to`, crop/scale/rotate). The engine
> composes each scene at the base canvas size; this crate says where, and how scaled, that finished picture
> goes inside a tile.

> **UI and output never disagree.** The rectangles below are the single source of truth for the multiview
> image. The Qt panel draws its preview from them, and the P1-6 renderer is given the **same config JSON and
> the same geometry JSON**; it must not recompute the grid.

## Exports

| function | result |
| --- | --- |
| `ferrous_multiview_abi_version()` | `0x10000` |
| `ferrous_multiview_version_string()` | static string |
| `ferrous_multiview_last_error()` | thread-local message; **not** cleared by success |
| `ferrous_multiview_string_free(s)` | frees any string this library returned |
| `ferrous_multiview_config_json(&out)` | the default `ferrous.multiview/1` config (it validates) |
| `ferrous_multiview_validate_json(config, &out)` | `{ "ok": bool, "errors": [{ "path", "code", "message" }] }` |
| `ferrous_multiview_geometry_json(config, canvas_w, canvas_h, &out)` | `ferrous.multiview.geometry/1` |

Codes: `0` OK, `-1` invalid argument (null, not UTF-8), `-3` canvas out of range, `-5` config does not validate,
`-7` config over 1 MiB, `-8` panic caught. Every call is wrapped in `catch_unwind`; on failure `*out` is null.
`validate` returns 0 with a result even for an invalid config (and for text that is not JSON: `invalid_json`);
`geometry` returns `-5` with the first failing path in `last_error` (`... and N more`).

## Config: `ferrous.multiview/1`

```json
{
  "schema": "ferrous.multiview/1",
  "auto_grid": true, "columns": 0, "rows": 0,
  "gap_px": 4, "margin_px": 8, "background": "#101014",
  "labels": { "enabled": true, "position": "bottom-left", "max_chars": 24 },
  "safe_area": false,
  "tiles": [ { "index": 0, "scene": "Game", "label_override": null, "fit": "contain", "muted": false } ],
  "projectors": [
    { "id": "main", "target": "scene", "scene": "Game", "display": null, "fullscreen": false,
      "window": { "x": 100, "y": 100, "width": 640, "height": 360 } }
  ]
}
```

Every field except `tiles[].index` and `projectors[].id/target` is optional and takes the default shown.
**Unknown fields are errors** (`unknown_field`): the same JSON feeds the panels and the renderer, so a typo must
not silently fall back to a default.

| field | rule |
| --- | --- |
| `columns`, `rows` | 0..=6. Ignored while `auto_grid` is true. With `auto_grid` false: both set = that grid; one set = the other is derived (and must stay within 6); both 0 = the auto grid |
| `gap_px` / `margin_px` | 0..=64 / 0..=256 requested spacing (may be scaled down, below) |
| `background` | `#RRGGBB` or `#RRGGBBAA` (passed through to the renderer) |
| `labels.position` | `top-left`, `top-right`, `bottom-left`, `bottom-right` |
| `labels.max_chars` | 1..=128, ellipsis included |
| `tiles[].index` | 0..=35, unique; row-major cell number (`col = index % columns`, `row = index / columns`). Sparse indices leave blank cells |
| `tiles[].scene` | required, non-empty (a tile without a source is an error) |
| `tiles[].label_override` | replaces the scene name in the label when non-blank, at most 128 chars |
| `tiles[].fit` | `contain` (default), `cover`, `stretch` |
| `tiles[].muted` | passed through for the audio side |
| `projectors[]` | see **Projector model** |

Validation errors (path, code): `$ invalid_json`, `type`, `unknown_field`, `missing_field`, `out_of_range`,
`unsupported_schema`, `bad_color`, `unknown_position`, `unknown_fit`, `too_long`, `duplicate_index`,
`index_out_of_grid`, `missing_source`, `too_many_tiles`, `grid_too_small`, and for projectors `missing_id`,
`duplicate_id`, `missing_target`, `unknown_target`, `missing_scene`, `bad_display`, `window_too_small`,
`window_too_large`. All errors are reported in one pass, in a stable order, with paths like `tiles[2].fit` or
`projectors[0].window.width`.

## Geometry: `ferrous.multiview.geometry/1`

`canvas_width` x `canvas_height` is the size the grid is laid out in (the multiview window's or projector's
output size, 64 x 36 up to 16384 x 16384). All rectangles are integer pixels `{x, y, width, height}`, origin
top-left.

```json
{ "schema": "...geometry/1", "canvas": {"width","height"}, "background": "#101014",
  "grid": { "columns","rows","tile_width","tile_height","gap","margin","requested_gap","requested_margin","auto" },
  "safe_area": { "enabled": false, "rect": {...} },
  "tiles": [ { "index","scene","fit","muted","x","y","width","height",
               "source_rect","dest_rect","uv","safe_rect","label_text","label_rect" } ],
  "empty_cells": [ { "index","x","y","width","height" } ],
  "warnings": [ { "code", "message" } ] }
```

**Guarantees** (all tested for 1, 2, 3, 4, 5, 9 and 16 tiles on 1920x1080, 1080x1920, 2560x1080 and 96x54):
the output has exactly one rect per input tile, ordered by `index`; every tile, `dest_rect`, `safe_rect` and
`label_rect` lies inside the canvas (and inside its tile); tiles never overlap; all tiles have the same size; the
gap between neighbours is exactly `grid.gap`; the leftover pixels are split evenly so the grid is centred (within 1 px);
the same input gives the same bytes. No tiles gives a valid 1 x 1 grid with one empty cell.

### Minimum tile rule

Tiles are kept at **64 x 36 px or larger**. If the requested spacing would make them smaller, `gap_px` is scaled
down first (the largest gap that keeps the minimum, down to 0; warning `gap_reduced`), then `margin_px` the same way
(`margin_reduced`). Only if tiles are still below 64 x 36 with gap 0 and margin 0 do they shrink further, never below
1 px (canvases under 64 x 36 are refused), and the result carries `below_minimum_tile`. `grid.requested_*` keep the
asked-for values so a panel can show why they changed.

### Auto-grid algorithm

`cells` = the larger of the tile count and (highest index + 1). Every `columns` in 1..=6 is tried with the fewest
rows that hold `cells` (rows <= 6) and ranked by, in order:

1. **tile size**: readable (>= 160 x 90) before merely minimum (>= 64 x 36) before smaller;
2. the lowest cost `|ln(tile_aspect / (16/9))| + 0.12 x empty_cells`;
3. more columns on an exact tie (side by side beats stacked).

Scenes are 16:9-ish pictures, so this is the squarest grid for a landscape canvas and stacks rows on a portrait one;
the empty-cell term stops a grid that leaves a third of its cells blank from winning on aspect alone. With the default
4 px gap and 8 px margin (asserted in the tests):

| tiles | 1920x1080 | 1080x1920 | 2560x1080 | 96x54 |
| --- | --- | --- | --- | --- |
| 1 | 1x1 | 1x1 | 1x1 | 1x1 |
| 2 | 2x1 | 1x2 | 2x1 | 2x1 |
| 3 | 2x2 | 1x3 | 2x2 | 2x2 |
| 4 | 2x2 | 1x4 | 2x2 | 2x2 |
| 5 | 3x2 | 1x5 | 3x2 | 3x2 |
| 7 | 3x3 | 2x4 | 4x2 | 3x3 |
| 9 | 3x3 | 2x5 | 3x3 | 3x3 |
| 16 | 4x4 | 3x6 | 4x4 | 4x4 |
| 36 | 6x6 | 6x6 | 6x6 | 6x6 |

(columns x rows.) More than 36 tiles is `too_many_tiles`.

### Fit formulas

A tile shows a scene composed at the canvas size, so the source aspect is `canvas_width : canvas_height`
(`cw : ch`). With a tile `tw x th` at `(tx, ty)`:

- **contain**: if `tw*ch <= th*cw` then `w = tw, h = round(tw*ch/cw)` else `h = th, w = round(th*cw/ch)`;
  centred: `x = tx + (tw-w)/2`, `y = ty + (th-h)/2`. The limiting side is exact, the other is within 0.5 px.
- **cover**: if `tw*ch >= th*cw` then `w = tw, h = ceil(tw*ch/cw)` else `h = th, w = ceil(th*cw/ch)`;
  centred with `x = tx - (w-tw)/2`, `y = ty - (h-th)/2`. The limiting side is exact, the other is rounded up (< 1 px)
  so the tile is always fully covered.
- **stretch**: the tile itself.

Each tile reports three rectangles:

- `source_rect`: where the **whole scaled picture** lands. It has the canvas aspect within 1 px for contain and cover.
  For `cover` it **overflows the tile** (clip it to the tile); for contain/stretch it is inside.
- `dest_rect`: `source_rect` clipped to the tile, i.e. what is actually painted; always inside the tile.
- `uv`: the part of the picture that is visible, `{u0, v0, u1, v1}` in 0..1 (`0,0,1,1` unless cover crops).

### Labels and safe areas

`label_text` is `label_override` (if non-blank) else the scene name; control characters become spaces; it is cut to
`max_chars` Unicode characters **including** the ellipsis (`…`), so `max_chars` 10 gives nine characters and `…`,
and text of exactly `max_chars` is left alone. `label_rect` is anchored in the chosen corner, 4 px in: height
`clamp(tile_height/8, 12, 28)`, width estimated from the character count (`chars * ceil(0.55 * height) + 12`, capped at
the tile). It is `null` (with `label_text`) when labels are off.

`safe_area` is a **5% inset on every side** (broadcast title-safe; 0 for sides under 20 px). The geometry always
returns `safe_area.rect` for the whole canvas and `safe_rect` per tile so a UI can draw guides; when `safe_area` is true,
labels are anchored in the tile's `safe_rect` instead of the tile so they are not hidden by platform chrome or overscan.
The grid itself is not moved.

## Projector model

A projector is a window (or full screen) that shows one target:

| `target` | shows | `scene` |
| --- | --- | --- |
| `scene` | one scene (a source projector is the same with the scene chosen) | required |
| `program` | the live program output | ignored |
| `multiview` | the multiview grid, laid out with this config at the projector's own output size | ignored |

`display` is the shell's display id, or `null` for the default display. `fullscreen: true` uses the whole display and
ignores `window`. Otherwise `window` (`x`, `y` on the virtual desktop, within +-32768, may be negative on a second
monitor; `width` x `height` at least **160 x 90** and at most 16384) places it, and `null` lets the shell choose.
`id` is unique, non-empty, at most 64 characters. For a `multiview` projector, call `geometry_json` with the projector's
output size; the same config feeds every window so they match.

## Qt recipe

1. `config_json()` for defaults, or load the user's saved config; edit it in the panel.
2. On every change: `validate_json(config)`; show `errors[].message` next to the field named by `errors[].path`; do not
   apply while `ok` is false.
3. `geometry_json(config, w, h)` for the window's pixel size (and again on resize). Draw the preview **only** from the
   result: a tile `Item` at `x,y,width,height` with `clip: true`; the scene image at `source_rect`; the label at
   `label_rect` with `label_text`; `empty_cells` as placeholders; `safe_area.rect`/`safe_rect` as optional guides;
   `warnings` as a hint ("gap reduced to fit").
4. Hand the **same config and geometry JSON** to the engine for the auxiliary renderer (P1-6). The renderer draws
   `dest_rect` with `uv` per tile and never recomputes the grid, so what the panel previews is what the projector shows.
5. Free every returned string with `ferrous_multiview_string_free`; stage `ferrous_multiview_ffi.dll` with the other FFI
   libraries in `tools/package-qt.ps1`.

## Header

```
cd crates/ferrous-multiview-ffi
cbindgen --config cbindgen.toml --crate ferrous-multiview-ffi --output include/ferrous_multiview.h
```

`tests/header.rs` (unix) compiles `smoke.c` as C11 and `smoke.cpp` as C++17 with `-Wall -Wextra -Wpedantic -Werror`
and runs them; `tests/header/check.bat` does the same with MSVC.

## Tests

```
cargo test -p ferrous-multiview-ffi
cargo clippy -p ferrous-multiview-ffi --all-targets
cargo fmt -p ferrous-multiview-ffi -- --check
crates\ferrous-multiview-ffi\tests\header\check.bat
```
