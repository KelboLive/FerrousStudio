# ferrous-multiview-ffi

The **configuration and geometry** of the multiview grid and projector targets. C ABI
(`cdylib` + `staticlib` + `rlib`), header `include/ferrous_multiview.h`.

Pure data and integer math: no GPU, no engine, no window system, and not even `ferrous-core`, so it builds
and tests on Linux. It is the contract the Qt multiview/projector panels use now and the P1-6 auxiliary
renderer will use later.

> **Scope.** This computes **UI and auxiliary-render geometry only**. It does *not* reimplement the
> compositor's transform math (`ferrous_core::scene::Transform`, `fit_to`, crop/scale/rotate). The engine
> composes each scene at the base canvas size; this crate says where, and how scaled, that finished picture
> goes inside a tile. It opens no window and composes no picture: projectors are **configuration**, not a
> renderer.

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
| `ferrous_multiview_config_v2_json(&out)` | the default `ferrous.multiview/2` config (it validates) |
| `ferrous_multiview_validate_json(config, &out)` | `{ "ok", "schema", "errors": [{ "path", "code", "message" }] }` |
| `ferrous_multiview_validate_displays_json(config, display_count, &out)` | the same, plus `"displays": [0..n-1]`, with display existence checked |
| `ferrous_multiview_upgrade_json(config, &out)` | the same grid as a `ferrous.multiview/2` document, no projectors |
| `ferrous_multiview_geometry_json(config, canvas_w, canvas_h, &out)` | `ferrous.multiview.geometry/1` |
| `ferrous_multiview_sheet_json(config, sheet_w, sheet_h, tile_w, &out)` | `ferrous.multiview.sheet/1` (the live grid's tile-sized picture and its cost) |

Codes: `0` OK, `-1` invalid argument (null, not UTF-8), `-3` canvas out of range, `-5` config does not validate,
`-7` config over 1 MiB, `-8` panic caught. Every call is wrapped in `catch_unwind`; on failure `*out` is null.
`validate` returns 0 with a result even for an invalid config (and for text that is not JSON: `invalid_json`);
`geometry`, `sheet` and `upgrade` return `-5` with the first failing path in `last_error` (`... and N more`);
`sheet` also returns `-3` (message from the sheet module) for a tile width outside 16..=4096.

## Version negotiation

The **document** chooses the version: `validate` and `geometry` take either, and the `schema` field decides
which field set applies. There is no separate v1/v2 entry point for those two calls.

- `"schema": "ferrous.multiview/1"` → v1, with the v1 projector model. A **missing** `schema` also means
  v1, so a pre-v2 client's document is unchanged.
- `"schema": "ferrous.multiview/2"` → v2. `/2` must state it; a document without `schema` is always v1,
  so an unversioned document can never be interpreted with v2 rules.
- Anything else is `schema` / `unsupported_schema`; the two supported names are in the message.

The version a document states is the version that is validated: a v1 document is **not** silently upgraded.
A field that only the other version knows gets `schema_too_old` instead of a bare `unknown_field`, for example
`output` on a v1 document, or `tiles`/`label` on a v1 projector. A v2 document that uses the v1 projector
shape (`id`, `target`, `scene`, `window`) gets `unknown_field` with a message naming `/2`'s fields.

`upgrade_json` is the explicit migration: it returns the same grid and tiles as `ferrous.multiview/2`,
`projectors: []` (a v1 projector named a `target` and a display by string id, which v2 does not have) and the
default `output`. A v2 document is returned unchanged. Call it once when loading a stored v1 config; it refuses
an invalid document rather than migrating a broken one.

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

## Config: `ferrous.multiview/2`

```json
{
  "schema": "ferrous.multiview/2",
  "auto_grid": true, "columns": 0, "rows": 0,
  "gap_px": 4, "margin_px": 8, "background": "#101014",
  "labels": { "enabled": true, "position": "bottom-left", "max_chars": 24 },
  "safe_area": false,
  "output": { "width": 1920, "height": 1080, "fps": 30, "background": null },
  "tiles": [ { "index": 0, "scene": "Game", "label_override": null, "fit": "contain", "muted": false } ],
  "projectors": [
    { "display": 0, "fullscreen": true, "label": "Multiview", "tiles": [0, 1, 2, 3] },
    { "display": 1, "fullscreen": false, "label": null, "tiles": [0] }
  ]
}
```

The grid, labels, safe area and `tiles[]` are **identical to v1** (the same fields, the same rules, the same
geometry). What v2 adds:

| field | rule |
| --- | --- |
| `output.width`, `output.height` | 64..=16384 / 36..=16384, default 1920 x 1080. The size the flattened grid is composed at; pass it to `geometry_json` |
| `output.fps` | 1..=240, default 30. The projector output rate (the grid compose is capped here) |
| `output.background` | `#RRGGBB`, `#RRGGBBAA` or `null` (default). `null` inherits the grid `background` |
| `projectors[].display` | required, integer 0..=15. The shell's display index; existence is checked by `validate_displays_json`. **Unique** across projectors |
| `projectors[].fullscreen` | default `false` |
| `projectors[].label` | `null` (default) or non-empty text, at most 128 chars. Window chrome, not grid pixels |
| `projectors[].tiles` | required, non-empty list of unique indexes that exist in `tiles[]` |

At most **8** projector windows (`projectors` / `too_many_projectors`). A one-tile projector is a full-window
single-scene projector. The renderer that draws the flattened grid and opens these windows does **not exist
yet**; v2 is a validated configuration only.

### Display indexes exist

`display` is an index, so `validate_json` can only check its type and bound. Pass the shell's connected-display
count to `validate_displays_json`; a `/2` projector naming a display that does not exist is
`projectors[i].display` / `display_missing`, and the result carries `"displays": [0, 1, ...]` so the UI can show
the list. `0` is an argument error. A v1 projector names its display by string id, so the count does not apply
to a v1 document.

## Validation errors

All errors are reported in one pass, in a stable order, with paths like `tiles[2].fit`,
`projectors[0].window.width`, `projectors[0].display` or `output.fps`.

| code | meaning |
| --- | --- |
| `invalid_json`, `type`, `unknown_field`, `missing_field`, `out_of_range`, `unsupported_schema` | document shape and types |
| `schema_too_old` | a field that only the other (newer) version has, e.g. `output` on a v1 document |
| `bad_color`, `unknown_position`, `unknown_fit`, `too_long`, `bad_label`, `bad_display` | value not allowed |
| `duplicate_index`, `index_out_of_grid`, `missing_source`, `too_many_tiles`, `grid_too_small` | grid and tiles (both versions) |
| `duplicate_id`, `missing_id`, `missing_target`, `unknown_target`, `missing_scene`, `window_too_small`, `window_too_large` | v1 projectors |
| `missing_tiles`, `duplicate_tile`, `unknown_tile`, `duplicate_display`, `display_missing`, `too_many_projectors` | v2 projectors |

## Geometry: `ferrous.multiview.geometry/1`

`canvas_width` x `canvas_height` is the size the grid is laid out in (the multiview window's or projector's
output size, 64 x 36 up to 16384 x 16384). For a v2 config that is `output.width`/`output.height`. All
rectangles are integer pixels `{x, y, width, height}`, origin top-left.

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
the same input gives the same bytes. No tiles gives a valid 1 x 1 grid with one empty cell. The geometry of a v1
and a v2 document with the same grid is byte-identical.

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

## Sheet: `ferrous.multiview.sheet/1`

The document a **live grid** consumes (`docs/wip/perf/MULTIVIEW-DESIGN.md`, tier (a)): one picture of
the programme scene at *tile* size, which the grid draws into every tile, plus the integer cost the
GPU budget needs before a pixel changes.

`ferrous_multiview_sheet_json(config, sheet_w, sheet_h, tile_w, &out)` — `sheet_w` x `sheet_h` is the
canvas the grid is laid out in (the dock's 16:9 preview, or a projector's output size); `tile_w` is
the picture's width, `16..=4096`. Its height is **derived** from the sheet's aspect (`tile_h =
round(tile_w * sheet_h / sheet_w)`, made even) so the picture is a scaled copy of the canvas rather
than a crop, and no letterboxing is applied twice.

```json
{ "schema": "ferrous.multiview.sheet/1",
  "tile": { "width": 320, "height": 180 },
  "sheet": { "width": 1280, "height": 720 },
  "grid": { "columns": 3, "rows": 3 },
  "tiles": [ { "index","scene","fit","label_text","dest_rect","uv" } ],
  "empty_cells": [ ... ],
  "cost": { "composePixels","copyPixels","sheetPixels",
            "composeFractionOfSheet","copyFractionOfSheet",
            "readbackBytes","readbackRowBytes","ringVramBytes" },
  "warnings": [ { "code", "message" } ] }
```

`tiles[].dest_rect` and `tiles[].uv` are the **same** rectangles `ferrous_multiview_geometry_json`
returns for that sheet — this call does not reimplement the grid, so the panel, the renderer and a
projector cannot disagree. What it adds:

| field | meaning |
| --- | --- |
| `cost.composePixels` | `tile_w * tile_h`: what one compose of the picture writes |
| `cost.copyPixels` | the sum of every `dest_rect`: what the grid draws. Cannot exceed `sheetPixels`: the tiles partition the sheet |
| `cost.sheetPixels` | `sheet_w * sheet_h`, the reference for the two fractions |
| `cost.readbackBytes` | only if the picture is read back to the CPU: BGRA8 with each row padded to 256 bytes (`readbackRowBytes`) |
| `cost.ringVramBytes` | only if the picture is published as a shared ring: 3 slots x BGRA8 at the tile size |

64x36 to 16384x16384 for the sheet, `-3` outside it or for a tile width outside 16..=4096. The
document is deterministic. `cargo run -p ferrous-multiview --example sheet` prints it for a given
grid and tile size.

## Projector model

### v1 projectors

A `ferrous.multiview/1` projector is a window (or full screen) that shows one target:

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

### v2 projectors

A `ferrous.multiview/2` projector is a window on a **display index** showing a **set of tiles** from this
document's grid: `{display, fullscreen, label, tiles}`. It has no `target`; a one-tile list is the single full-scene
projector. `display` is unique (two windows cannot claim one display) and must exist; `fullscreen` defaults to false;
`label` is optional window chrome. It carries no `fps` of its own: the flattened grid is composed at `output.fps`, and a
projector window samples that. Program and scene targets stay in v1 documents until the renderer work decides whether
v2 grows a target field (that would be a schema bump, not an in-place field).

## Qt recipe

1. `config_json()` for v1 defaults or `config_v2_json()` for v2; load the user's saved document as it is.
2. On every change: `validate_displays_json(config, screenCount)` for a v2 document (`validate_json` when no display
   list is available); show `errors[].message` next to the field named by `errors[].path`; do not apply while `ok` is
   false. For a stored v1 document, offer/perform `upgrade_json` once instead of editing v2 fields into it.
3. `geometry_json(config, w, h)` for the window's pixel size (and again on resize); for a v2 document use
   `output.width`/`output.height` for the flattened grid. Draw the preview **only** from the result: a tile `Item` at
   `x,y,width,height` with `clip: true`; the scene image at `source_rect`; the label at `label_rect` with
   `label_text`; `empty_cells` as placeholders; `safe_area.rect`/`safe_rect` as optional guides; `warnings` as a hint
   ("gap reduced to fit").
4. Hand the **same config and geometry JSON** to the engine for the auxiliary renderer (P1-6). The renderer draws
   `dest_rect` with `uv` per tile and never recomputes the grid, so what the panel previews is what the projector
   shows.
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
