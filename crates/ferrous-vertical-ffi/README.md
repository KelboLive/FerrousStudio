# ferrous-vertical-ffi

The data and geometry the Qt **vertical canvas editor** needs: canvas presets, default placements for
a scene, a plan to start editing from, and validation. A C ABI (`ferrous_vertical_ffi.dll`).

**The engine is the renderer; this crate is the opinion.** It suggests placements and refuses invalid
ones. The shell stores them in the scene's `vertical` list and the engine renders from that same list
(`Scene::vertical_layout`), so the preview and the output cannot disagree.

* **No GPU, no engine, no pixels.** It only chooses `x`, `y`, `scale_x`, `scale_y` of the engine's own
  `Transform`. Crop, rotation, opacity, resampling and blend are carried over untouched. Where it needs
  the size of a box it uses the same definition as `Transform::output_size`: `(source - crop) * scale`,
  rotated about its centre.
* **No new fields.** Everything written is a `ferrous_core::scene::VerticalPlacement` (`item_id`,
  `visible`, `transform`); the tests load it into the real types, put it in a real `Scene` and ask the
  engine's own `vertical_layout` what it would draw.
* **Deterministic.** Same scene and canvas give the same bytes (object keys are sorted; numbers are the
  shortest decimal of their `f32`).

Conventions are the house ones: `int32_t` results are 0 or a negative `FERROUS_VERTICAL_E_*` code with
the reason in `ferrous_vertical_last_error()` (a later success does not clear it); strings out are
Rust-owned and freed with `ferrous_vertical_string_free`; strings in are NUL-terminated UTF-8; every
entry point is wrapped in `catch_unwind`.

## Exports

```c
uint32_t    ferrous_vertical_abi_version(void);      // major<<16 | minor; the shell refuses a mismatch
const char *ferrous_vertical_version_string(void);   // static, do not free
const char *ferrous_vertical_last_error(void);       // thread-local, do not free
void        ferrous_vertical_string_free(char *s);   // null is fine

FerrousVerticalCode ferrous_vertical_presets_json(char **out_json);
FerrousVerticalCode ferrous_vertical_defaults_json(const char *scene_json, uint32_t canvas_width,
                                                   uint32_t canvas_height, const char *mode, char **out_json);
FerrousVerticalCode ferrous_vertical_validate_json(const char *scene_json, uint32_t canvas_width,
                                                   uint32_t canvas_height, char **out_json);
FerrousVerticalCode ferrous_vertical_plan_json(const char *scene_json, uint32_t canvas_width,
                                               uint32_t canvas_height, char **out_json);
```

| Code | Value | Meaning |
|---|---|---|
| `OK` | 0 | |
| `E_INVALID` | -1 | null or non-UTF-8 argument, null output pointer |
| `E_RANGE` | -3 | canvas outside 144x144 to 16384x16384 (defaults, plan) |
| `E_MODE` | -4 | mode is not `fit`, `fill`, `stretch` or `centre` (lower case) |
| `E_SCENE` | -5 | not JSON, or does not load as the engine's scene type, or over 10 000 items |
| `E_TOO_LARGE` | -7 | scene text over 8 MiB |
| `E_PANIC` | -8 | a panic was caught at the boundary; the call had no effect |

`validate_json` returns 0 whatever it finds (problems are data, even text that is not JSON or a zero
canvas); its API errors are `E_INVALID` and `E_TOO_LARGE` only.

## The input document

`scene_json` is a scene object (as in the collection) or an **envelope** around one:

```json
{ "scene": { "name": "Main", "items": [ ... ], "vertical": [ ... ] },
  "main_canvas": [1920, 1080],
  "sizes": { "12": [1920, 1080] },
  "mode": "fit" }
```

All three extras are optional and are inputs to this crate only (nothing is written into the scene):

* `main_canvas`: the main canvas size, default 1920x1080 (the engine passes it as `main`).
* `sizes`: native size by item id, for sources whose size only the running engine knows (the engine
  records it per item; the editor has it). Without it: colour, test pattern, browser and a camera with
  a resolution use their own settings; a capture (display, window, game, media, link) or a camera with
  no resolution is **assumed** to be the main canvas (reported as `assumed_size` in `notes` and
  `"size_basis": "assumed"`); an image, text, nested scene, clone or plugin has **no known size** and
  gets the plain mapping.
* `mode`: used by `plan` only; default `fit`.

## Presets (`ferrous_vertical_presets_json`)

`{ schema: "ferrous.vertical.presets/1", advisory: true, safe_area_source, safe_area_rule, limits,
presets: [ { id, label, width, height, aspect, safe_area: { top, bottom }, note } ] }`

| id | size | safe area (top / bottom) |
|---|---|---|
| `9x16-1080` | 1080 x 1920 | 220 / 420 |
| `9x16-720` | 720 x 1280 | 147 / 280 |
| `1x1-1080` | 1080 x 1080 | 0 / 0 |
| `4x5-1080` | 1080 x 1350 | 0 / 0 |
| `portrait-custom` | 1080 x 1920 to start (`custom: true`, `constraints`: 144 to 16384, portrait) | by the rule |

**The safe-area numbers are advisory.** Platforms change their apps and publish different figures; for
a 1080x1920 frame, guidance gathered for TikTok is about 108 px at the top and 320 px at the bottom,
for Instagram and Facebook Reels about 220 px and 420 px, for YouTube Shorts about 120 px and 300 px
(third-party summaries of the platforms' own ad guides; none is authoritative or permanent). The
crate uses the **cautious end, 220 px top and 420 px bottom at 1080x1920, scaled with the canvas
height** (`round(h * 220 / 1920)`, `round(h * 420 / 1920)`), so a face inside it is clear of all three.
**Rule:** canvases at least 1.6 times as tall as wide get the insets; any other shape has none. Always
preview the final upload. Sources searched on 2026-12-03:
<https://www.ignitesocialmedia.com/content-creation/what-are-the-safe-zones-for-tiktoks-and-instagram-reels/>,
<https://postplanify.com/blog/social-media-safe-zones-2026-complete-guide>,
<https://merginit.com/tools/safe-zone-checker>.

## Defaults (`ferrous_vertical_defaults_json(scene, w, h, mode)`)

`{ schema: "ferrous.vertical.defaults/1", mode, canvas, main_canvas, safe_area, placements, items,
cropped, hidden, skipped, notes }`.

* `placements` is exactly the scene's `vertical` array: `[ { item_id, visible, transform } ]`, one per
  item with a picture, in item order. Existing placements in the scene are ignored here (`plan` keeps
  them).
* `items[]`: `{ item_id, name, role, origin, behaviour, size, size_basis, approximations }`.
* `cropped[]`: placed items cut by the canvas edge: `{ item_id, name, visible_fraction, edges }`
  (`left`/`right`/`top`/`bottom`; from the axis-aligned bounds of the rotated box).
* `hidden[]`: `{ item_id, name, reason }`: `hidden_in_main`, `hidden_by_placement`,
  `full_frame_overlay`, `outside_canvas`.
* `skipped[]`: sources with no picture (`application_audio`), reason `no_video`.
* `notes[]`: `assumed_size`, `pending_layout` (an imported OBS layout that is not resolved: plain
  mapping), `orphan_placement` (plan only).

### Mapping formula

The main canvas `M = (mw, mh)` is mapped onto the vertical canvas `V = (cw, ch)` by `p' = k * p + o`,
per axis, and applied to `x`, `y`, `scale_x`, `scale_y` (the rotation centre moves like a point, so
rotation, crop, opacity, filter and blend are untouched):

| mode | `kx`, `ky` | `ox`, `oy` | means |
|---|---|---|---|
| `fit` | `min(cw/mw, ch/mh)` both | `(cw - mw*k)/2`, `(ch - mh*k)/2` | the whole layout fits, letterboxed |
| `fill` | `max(cw/mw, ch/mh)` both | same | the layout covers the canvas; the sides are cut |
| `stretch` | `cw/mw`, `ch/mh` | 0, 0 | the layout is stretched to the canvas (aspect lost) |
| `centre` | 1, 1 | `(cw - mw)/2`, `(ch - mh)/2` | native size, centred, overflow cut |

`x` and `y` are rounded to 0.001 px and scales to 1e-6.

### Per-source behaviour (frame-filling sources)

A **frame-filling** source is one whose box (after crop, scale and rotation, axis-aligned) covers at
least 90% of the main canvas on both axes and whose size is known. It is placed by its role; every
other source (widgets, logos, text, an unknown size) simply gets the mapping above.

| role | `fit` | `fill` | `stretch` | `centre` |
|---|---|---|---|---|
| **camera** (`video_device`) | fills the safe area: height = safe height, centred in it (`camera_safe`) | same | covers the whole canvas (`stretched`) | mapped, then kept out of the chrome |
| **capture** (display, window, game, media, link) | contained, letterboxed, centred (`contained`) | covers the canvas (`covered`) | stretched | mapped |
| **graphic** below a camera or capture (a background) | covers the canvas, so the bars are not empty | covers | stretched | mapped |
| **graphic** with nothing above it (a 16:9 overlay) | **hidden** (`full_frame_overlay`) | covers | stretched | mapped |

Rotation under `stretch` is an approximation (the engine scales the box, then rotates it; it cannot
shear): such items list `rotation_with_stretch` in `approximations`.

### Safe-area rule for cameras

A camera must not sit under the platform chrome. In every mode except a deliberate `stretch` of a
frame-filling camera, after placement the camera's box (axis-aligned bounds, rotation included) is
kept inside the safe rows `top .. ch - bottom`: if it is **taller** than the safe rows it is scaled
down (uniformly, aspect kept) to their height and centred in them; if it merely **overlaps** the top
or bottom chrome it is moved the shortest distance into the safe rows (down from the top chrome, up
from the bottom chrome). Such items report `camera_clamped`. Only the vertical rows are constrained;
the horizontal position is the mapped one.

Items with `visible: false` stay hidden. An item that the mapping puts entirely off the canvas
is hidden with reason `outside_canvas` (only when its size is known).

## Plan (`ferrous_vertical_plan_json(scene, w, h)`)

Same document as defaults (`schema: "ferrous.vertical.plan/1"`), but the editor's starting point: a
placement the scene already has is **kept** (`origin: "existing"`, `behaviour: "existing"`) and the
rest get the default for the envelope's `mode` (`fit` if absent). `cropped` and `hidden` describe the
final placements. A placement for an item that is not in the scene is left out with an
`orphan_placement` note.

## Validation (`ferrous_vertical_validate_json(scene, w, h)`)

`{ ok, errors: [ { path, code, message } ], warnings: [ { path, code, message, source } ] }`. Paths are
like `scene.vertical[3].transform.scale_filter`, `scene.items[2].id`, `canvas`, `mode`.

| Code | Kind | Meaning |
|---|---|---|
| `malformed_json`, `scene_type` | error | not JSON; not a scene object, or does not load as the engine's `Scene` |
| `canvas_zero`, `canvas_range` | error | a zero side; outside 144 to 16384 |
| `unsupported_mode` | error | the envelope's `mode` is not one of the four |
| `unsupported_value` | error | `scale_filter` or `blend` that the engine does not know |
| `placement_type` | error | a placement that does not load as `VerticalPlacement` (missing or mistyped field) |
| `duplicate_item_id` | error | two items with one id |
| `duplicate_placement` | error | two placements for one item |
| `unknown_item` | error | a placement for an item that is not in the scene |
| `scale`, `non_finite` | error | a zero or non-finite scale; a non-finite position, rotation or opacity |
| `too_many` | error | over 10 000 items or placements |
| `outside_canvas` | warning | a visible source entirely outside the canvas (name in `source`) |
| `under_chrome` | warning | a visible source entirely under the top or bottom chrome (name in `source`) |
| `opacity_range` | warning | opacity outside 0 to 1 |

Warnings are computed on what the engine would draw: the item's own placement, or, without one, the
engine's automatic layout (`Scene::vertical_layout`). They need a known source size and skip items
with an unresolved `pending_layout`.

## Qt recipe

1. **Open the vertical editor** for a scene. Build the envelope (the scene JSON the shell already
   holds, the main canvas size, and `sizes` from the engine's per-item native sizes). Offer the
   presets from `presets_json` (and the custom size, 144 to 16384).
2. **Plan:** `ferrous_vertical_plan_json(envelope, w, h)`. Draw the canvas, the safe-area bands
   (`safe_area`, shown as advisory), the placements, and list `cropped` and `hidden` so the user sees
   what the mode did. "Reset to mode" calls `ferrous_vertical_defaults_json(envelope, w, h, mode)`
   instead.
3. **Edit placements** (drag, scale, rotate, toggle visibility) in the shell, writing
   `{item_id, visible, transform}`; use the engine's own `Transform` handle code for the gestures.
4. **Validate** after each change: `ferrous_vertical_validate_json(scene with vertical, w, h)`. Block
   storing on `errors` (show each path); show `warnings` by source name.
5. **Store:** write `placements` into the scene's `vertical` list through the normal collection setter
   (one undo step). The engine reads the same fields, so the preview and the output cannot disagree.

## What the vertical editor still needs

* The vertical canvas size is the shell's (Settings > Video); this crate does not store it.
* Native source sizes for `sizes`, from the engine, so frame-filling detection and the warnings cover
  images, text, nested scenes and clones.
* The editor UI itself: canvas view, safe-area overlay, handles, the mode picker and the lists.
* A per-item "reset to default" (call `defaults` and take that item's placement).
* If `VerticalPlacement` cannot express something wanted (a per-item "fit" mode that survives later
  edits, a locked flag, crop animation), that is a core change; this crate does not invent fields.

## Header and regeneration

`include/ferrous_vertical.h` is generated and checked in:

```text
cd crates/ferrous-vertical-ffi
cbindgen --config cbindgen.toml --crate ferrous-vertical-ffi --output include/ferrous_vertical.h
```

`tests/header.rs` compiles it as C11 and C++17 (`-Wall -Wextra -Wpedantic -Werror`), links the built
library and runs `tests/header/smoke.c` and `smoke.cpp`. On Windows run
`crates\ferrous-vertical-ffi\tests\header\check.bat` (MSVC).

## Packaging (`tools/package-qt.ps1`)

`tools/` is outside this task, so it is **not** changed here. To ship the DLL: add
`-p ferrous-vertical-ffi` to the `cargo build --release ...` line, then follow the
`ferrous_tiktok_ffi.dll` pattern (assert `target\release\ferrous_vertical_ffi.dll` exists, copy it into
the staging folder, assert it staged).

## Limits

Scene text 8 MiB; 10 000 items and placements; canvas 144 to 16384 per side; mode text 32 bytes. Huge
or hostile numbers (zero or negative scales, crops larger than the source, `u64::MAX` ids) give a
result, never a panic.

## Tests

`cargo test -p ferrous-vertical-ffi` (31 unit tests + the header test): presets and their safe areas;
placements for every mode load into the real `VerticalPlacement`, a real `Scene`, and agree with the
engine's `vertical_layout`; fit, fill, stretch and centre geometry (aspect within 1 px, centred);
camera safe-area bias and clamping (every mode, rotated cameras, other canvases); full-frame graphics
as background, overlay or hidden; rotation, crop, opacity and blend preserved; deterministic bytes;
plan keeps existing placements; every validation error with its path and the warnings by name
(including unicode names); duplicate and unknown ids; zero and out-of-range canvas; oversized scene;
hostile numbers; null arguments.
