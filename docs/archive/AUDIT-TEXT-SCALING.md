# Audit: text scaling and "distortion" while docks are resized

Task: the owner reports text distortion when docks are resized. This audit covers the egui shell
(`app/`) and the engine's preview sizing (`crates/ferrous-engine`), ranks every cause found, and
records the fixes made and what still needs a screen.

- Branch `ui/modern-shell`, base commit `4049baa`; findings and fixes are against the working tree.
- **No release build and no app launch were used.** Verification was `cargo check/test` (debug), the
  unit tests added here, and static reading. Where a claim is about what the eye sees, it is marked
  `[needs screen]`.
- No colours, sizes, radii, spacing or type tokens were changed. The edits are placement and
  label-fitting only.

## 0. Summary

| # | Cause | Where | Looks like | State |
|---|---|---|---|---|
| A | The preview picture is drawn at a **fractional, per-frame-changing scale** (texture size ≠ pane size) | `app/src/app/preview.rs:438` (`picture_rect`), `:624` (`note_preview_drawn`), `:674` (`sync_preview_config`) | Text *inside* the preview (browser, desktop, game UI, captions) softens and shimmers while a splitter moves; a sharpness step every 64 px on the CPU-upload path | Destination rect now snaps to whole physical pixels (A is not removable there: the texture size is fixed between requests); test passes |
| B | The action-button label shrank by **a fraction of a point per frame** (the only continuous font-size in the app) | `app/src/widgets.rs:205` (`fitted_label`), used at `:324`; was `font = font * room / width` | "Start Streaming" squashes/rubber-bands when the Controls dock is dragged below ~125 pt (its designed minimum is 144 pt, where body fits and nothing shrinks); glyph shapes change size by size | Fixed: body → micro → micro+`…`, both ramp integers; tests pass |
| C | The status bar paints **one galley per token** at a fractional x, so the gaps quantise to whole pixels independently | `app/src/app/status.rs:348` (`status_token`), `:418` (run painter) | The status row trembles by up to one pixel per gap while the window is resized; the glyphs themselves stay crisp | Not fixed (cosmetic, screen-only judgement); test spec below |
| D | Tab titles re-elide per pixel of a drag | `app/src/layout.rs:741` (`fit_tab_title`) | The title gets one character longer/shorter per few pixels — normal ellipsis behaviour, text stays crisp | Not a defect; dismissed with evidence |
| E | Fractional sizes off the type ramp (9.5, 10.5, 12.5, 13.5, 16, 26) | see §5 | Slightly different face quality at some DPIs, **independent of resizing** | Dismissed as a resize cause; recorded as polish debt |

Two causes are text-size/scale changes that track a dock drag (A and B). C is a one-pixel
quantisation of *positions*. Everything else that looks like "distortion" while resizing was
checked and is either crisp by construction or unrelated to resizing.

## 1. How this app's text is painted (the model used below)

One paragraph of mechanism, because it decides which things can and cannot distort:

1. Text is laid out in **points** at a size from the integer ramp 11 / 12 / 13 / 15
   (`app/src/theme.rs:411-417`), plus a few off-ramp literals (§5). The family is the Windows UI face
   with no scale tweak: `FontId::new(size, family)` (`app/src/fonts.rs:130-132`).
2. Glyphs are rasterised at `size × pixels_per_point` physical pixels of em, cached per face, glyph,
   **metrics**, and sub-pixel bin (`epaint-0.37.0/src/text/glyph_atlas.rs:289-294`; metrics carry
   `scale`/`ascent`/`row_height` — `styled_metrics.rs:32-68`). So a *different size* is a different
   atlas entry; a different *position fraction* is a sub-pixel bin, not a new size.
3. At tessellation, each text shape's galley origin is snapped to the physical pixel grid:
   `galley_pos.round_to_pixels(ppp)` when `round_text_to_pixels` is true
   (`epaint-0.37.0/src/tessellator.rs:2259-2263`; default true at `:742-744`). The app never overrides
   tessellation options (`rg tessellation_options app/src` finds nothing).
4. Therefore **fractional positions and fractional pane widths do not blur text**: the origin is
   snapped per shape, and glyphs keep sub-pixel advances inside the galley. What *can* distort is
   (a) the **font size changing** (B), (b) the text being **part of a picture drawn at a fractional
   scale** (A), and (c) several shapes whose origins are snapped **independently** (C).

## 2. Cause A — the preview picture is drawn at a changing, non-integer scale

### Mechanism

`paint_canvas_image` draws the preview as a textured rectangle in **points**
(`app/src/app/preview.rs:416-421`). The texture's size in **pixels** is decided elsewhere, and the
two are not the same number:

- **Default path (`video.gpu_preview = true`, `crates/ferrous-core/src/settings.rs:462`).** The shell
  registers the compositor's shared texture (`app/src/app/preview.rs:346-377`). The shared ring is
  allocated at the **canvas size** of the renderer that composes it
  (`crates/ferrous-engine/src/lib.rs:365-371`), i.e. 1920 × 1080 for a 1080p canvas.
- **CPU-upload path (`gpu_preview = false`).** The shell asks for
  `px = round(rect.width × ppp)` (`preview.rs:624-625`) and the config rounds it **up to 64**
  (`preview.rs:681-682`, `(px.div_ceil(64) * 64).clamp(160, canvas)`), so the picture is composed at
  `t = 64·⌈p/64⌉` and uploaded at that size.

The drawn width is `p` pixels (`p = rect.width × ppp`). The scale factor is therefore
`s = p / texture_px`:

| pane px `p` | CPU path texture `t` | CPU `s` | shared path `s` (1920) |
|---|---|---|---|
| 300 | 320 | 0.9375 | 0.1563 |
| 301 | 320 | 0.9406 | 0.1568 |
| 320 | 320 | **1.0000** | 0.1667 |
| 321 | 384 | 0.8359 | 0.1672 |
| 333 | 384 | 0.8672 | 0.1734 |
| 480 | 512 | 0.9375 | 0.2500 |
| 641 | 704 | 0.9105 | 0.3339 |
| 853 | 896 | 0.9520 | 0.4443 |
| 1280 | 1280 | **1.0000** | 0.6667 |
| 1920 | 1920 | **1.0000** | **1.0000** |

Two things follow, and both are visible on text *inside* the picture (a captured browser page, a
desktop app, in-game UI, burned-in captions):

- Within one 64-px step the scale changes **every frame of a drag** (e.g. 0.9375 → 0.9406 across one
  pixel), so the whole picture — its text most of all — resamples at a new phase and scale
  continuously. Snap nothing and it looks like the picture "breathes".
- At each 64-px boundary the CPU path's texture size jumps (320 → 384 at p = 321), so the sharpness
  changes by ~16 % in one pixel of drag. That is the "text distortion when resizing" signature on the
  CPU path.
- The shared path never steps, but it is a 3×–2.2× minification of a canvas-sized texture
  (1/3 at 640 px, 1/2.25 at 853 px). Linear minification of a 1/3 scale is soft no matter what; the
  *change* while dragging is the shimmer.

### Fix made (geometry only)

`picture_rect` now fits the canvas shape to the pane, centres it, and snaps each edge to a whole
physical pixel (`app/src/app/preview.rs:431-444`):

```rust
fn snap_to_pixels(rect: Rect, ppp: f32) -> Rect {
    use egui::emath::GuiRounding as _;
    Rect::from_min_max(rect.min.round_to_pixels(ppp), rect.max.round_to_pixels(ppp))
}
```

Used by the Preview dock (`:582`), both canvas panes (`:849`), the projector window and the
source-projector window (`app/src/app/dialogs.rs:150-157`, `:243-250`). `canvas_pane` now derives the
hit-test `scale` **from the snapped rect** (`:850`), so the pointer transform and the drawn picture
agree.

Consequences, honestly:

- The sampling phase of the quad no longer drifts sub-pixel by sub-pixel as the pane moves, and for a
  pane whose snapped pixel width equals the texture width (a multiple of 64 on the CPU path, 1920 on
  the shared path) the draw is now exactly **1:1** instead of ~0.99×, because the texture request is
  taken from the same snapped rect (`:624-625`).
- It **cannot** remove the resample itself: the texture size is fixed between preview-config updates
  (deliberately — changing the compose size every frame is what the 64-px quantum exists to avoid).
  Removing it needs a product decision (§8).

### Headless test

`the_picture_rect_snaps_to_whole_pixels_and_keeps_the_canvas_shape`
(`app/src/app/preview.rs:1316`). At ppp 1.0 / 1.25 / 1.5 and panes 300×180, 321×181, 641×361,
853×480 it asserts:

- every edge × ppp is within 1e-3 of an integer;
- the rect is inside `avail` (plus a half pixel) and centred within half a pixel;
- the snapped shape is within 1 % of 16:9.

## 3. Cause B — the action label shrank by a fraction of a point every frame

### Mechanism (before)

`app/src/widgets.rs` (old lines 279-285):

```rust
let mut font = theme::TYPE_BODY;                    // 12
let mut galley = p.layout_no_wrap(label, font_ui(font), ink);
let room = rect.width() - theme::icon_column();     // −20
if galley.size().x > room && room > 0.0 {
    font = (font * room / galley.size().x).max(theme::TYPE_MICRO);   // 12·room/W12
    galley = p.layout_no_wrap(label, font_ui(font), ink);
}
```

- This is the **only** place in the app where the font size depends on the pane width (verified by
  `rg` for arithmetic feeding `font_ui|font_mono|font_display`; every other call passes a ramp
  constant or a static literal).
- The shrink window is small — `font` is fractional while `room` is between `11·W12/12` and `W12`,
  measured as 74.62–81.41 pt, i.e. a **button of 94.6–101.4 pt** (about 7 pt of splitter travel) — but
  inside it the size changes with every pixel step: `12·(width − 20)/W12` gives ~7 distinct fractional
  sizes, 11.0 … 11.9.
- A new size is a new glyph-atlas key (metrics include the scale, `styled_metrics.rs:32-68`), so the
  label is re-shaped and every glyph re-rasterised on each new width. The rendered width is not a
  linear function of the requested size, so the label visibly squashes and hops rather than shrinking
  smoothly — and at 125 %/150 % each fractional size lands on a different physical scale again.
- It also had a real escape: `room` left only 20 pt for a lead + gap of 14 + 8 = 22 pt
  (`action_button`), so at the 11 pt floor the label could overrun the button by 2 pt.
- The window is **below** the Controls column's designed minimum: at a 144 pt pane the button is
  120 pt wide and body fits (§3 measurements), so this squashed only for a dock dragged under
  ~125 pt. Still the only continuous font size in the app, and the report is about resizing docks.

### Fix made

`fitted_label` (`app/src/widgets.rs:205-236`) selects **whole ramp sizes only**, the same rule the
mixer already uses for channel names (`fitted_name`, discrete body/micro/ellipsis):

- body (12) if the whole label fits `room`;
- else micro (11) if the whole label fits;
- else micro with a trailing `…`, cut at the longest prefix that fits with the ellipsis.

`action_button` (`:324-325`) now computes `room = rect.width() − lead − gap` (no extra inset: the
Controls column's documented minimum of 120 pt of content is meant to fit "Start Streaming" at body
size — it does, see the measurements) and paints the returned galley. The label can no longer be a
size between 11 and 12, so a drag switches size at most once and never re-rasterises per pixel.

### Measured (app face, `cargo test -p ferrous the_controls_minimum -- --nocapture`)

```
Start Streaming: body 81.41 pt, micro 74.62 pt, room 98.00 pt
                 (button needed: body 103.41, micro 96.62)
```

What that means, with the same arithmetic the button uses:

- The Controls column's minimum is a **pane** of 144 pt (`CONTROLS_COLUMN_MIN_W`), i.e. 120 pt of
  content after the dock body's 2 × 12 padding. `theme::card()` has no inner margin inside a dock
  (`app/src/theme.rs:1034-1036`), so the primary button is 120 pt wide at that minimum and the label's
  room is 120 − 14 − 8 = **98 pt**. Body needs 81.41, so at the documented minimum the label is
  **body and nothing shrinks**.
- The old continuous formula was fractional only while `room` was between `11/12 · 81.41 = 74.62` and
  81.41, i.e. a button of 94.6–101.4 pt. That is a **dock dragged below ~125 pt** (button = pane − 24),
  *under* the designed minimum — a ~7 pt window in which the old label slid through ~7 fractional
  sizes (~11.0 … 11.9). Hence "rubber band when the dock is made small", not at normal widths.
- In that window the old code also allowed the group (label + 14 + 8) to overrun the 20 pt gutter it
  reserved (`room = width − icon_column()`), by up to 2 pt at the floor.

The `room = 98` assertion protects the property that matters: micro (74.62) plus the 14 pt lead and
8 pt gap = 96.62 ≤ 120, with ~23 pt to spare.

**Test-harness trap found here:** the first version of these two tests created a `Context` without the
app's font definitions. `theme::font_ui` names a custom family, so the family was unresolved and the
fallback face advanced a fixed ~8 pt per character: it measured **120 pt for both 11 pt and 12 pt**,
and the Controls assertion failed with "Start Streaming is 120 pt". The expectations were not wrong —
the measurement was. Both tests now call `ctx.set_fonts(crate::fonts::definitions())`, exactly as
`app/src/app/status.rs:764-775` documents (a context that never installs the face measures egui's
bundled one instead). Any future label test must do the same.

### Headless tests

- `an_action_label_uses_whole_sizes_and_elides_instead_of_squashing`
  (`app/src/widgets.rs:449-492`): with `room` above the body width → font size exactly 12 and width
  equals the body galley; between micro and body → exactly 11 and the *whole* label fits (not a
  squeezed body); below micro → exactly 11, text ends in `…`, and the result fits the room.
- `the_controls_minimum_fits_start_streaming_at_micro` (`:497-535`): asserts the 11 pt label plus the
  14 pt icon lead and 8 pt gap fits inside `CONTROLS_COLUMN_MIN_W` minus the dock's 2 × 12 pt
  padding. This turns the layout comment at `layout.rs:144-147` into a font-metric assertion.

## 4. Cause C — status-bar tokens snap their origins independently

`status_token` (`app/src/app/status.rs:348-371`) paints each cell with its own
`painter.text(pos2(x, baseline), …)`; `StatusLine::draw` (`:418-455`) advances `x` by the
*unrounded* painted width and a gap, and the next token is a separate text shape. Each shape's origin
is snapped at tessellation (§1.3), so the painted gap is

```
gap' = round_ppp(x + w + g) − round_ppp(x + w)  ∈  { g − 1/ppp … g + 1/ppp }
```

i.e. within one physical pixel of the intended gap, but the *pattern* of which gaps get the extra
pixel changes as `x` values drift during a window/dock resize. The row therefore trembles by ≤1 px
per separator while the width changes; the glyphs themselves are crisp (each galley is snapped as a
unit). It is not "distortion" in the sense of glyphs being redrawn wrong, and worth at most a polish
ticket; it is recorded because the owner's report says "docks", and the status bar is a dock-sized
thing that visibly moves when the window is resized.

Possible placement-only fixes, if it ever matters: lay the run out as **one** galley (or snap `x` to
`round_to_pixels` before each paint so the returned right edge equals the painted one). Both change
hover-target geometry, so they need a screen check; none was made here.

**Test spec (not implemented):** over `Context::tessellate` of a synthetic status run at ppp 1.25,
assert every `Primitive::Mesh`/text primitive's painted rect min lies on the pixel grid, and that
successive token origins differ from the intended gap by at most `1/ppp`.

## 5. Investigated and dismissed (with the evidence)

- **Tab titles** (`app/src/layout.rs:741-756`): `fit_tab_title` sets `LayoutJob.wrap.max_width` to the
  tab's available width and the overflow character renders at layout time, so the title gets one
  character longer/shorter per few pixels. Each galley is freshly laid out at 12 pt and snapped —
  crisp, no rescale. This is normal elision, not distortion. Existing test
  `a_tab_title_that_does_not_fit_is_elided_not_clipped` (`layout.rs:991-1009`).
- **Mixer channel names** (`app/src/mixer.rs:2310-2333`): already discrete (`NameFit::Body | Micro |
  Ellipsis`), so no continuous size. This was the template for the button fix.
- **Off-ramp fractional sizes** — 9.5 (`canvas_badge`, `app/src/app/preview.rs:389`), 10.0
  (`app/src/filters_ui.rs:687`), 10.5 (compact
  controls), 12.5 / 13.5 (tiles), 16.0 (`Starting.` and `Preview disabled` overlays), 26.0
  (`TextStyle::Name("display")`): static, and epaint rasterises each at `size × ppp` without dropping
  it (`docs/archive/UI-DPI.md` §3, which audited this before and found the same). They do not change when a
  dock is resized. Recorded as ramp debt, not a cause.
- **Fractional rectangle positions / pane widths**: every shape's origin is snapped per shape
  (`epaint-0.37.0/src/tessellator.rs:2259-2263`; rects too via `round_rects_to_pixels`), so a
  fractional dock width cannot blur a label.
- **`pixels_per_point` handling**: the app never sets it; egui-winit derives it from the monitor and
  Ctrl +/- changes egui's zoom factor. The galley records the ppp it was laid out at and tessellation
  warns on a mismatch (`tessellator.rs:2247`). No app-side ppp maths touches text.
- **Font loading**: `app/src/fonts.rs:130-132` uses `FontId::new(size, family)` with no `FontTweak`
  scale or y-offset, so the rasterised em is exactly `size × ppp`.
- **Dock-resize stepping**: the shell's dock arithmetic is in points and does not quantise text. The
  only 64-px quantisation in the text path is the preview texture request (cause A).
- **Font family mismatches** (egui's default proportional instead of `theme::font_ui`, listed in
  `docs/archive/UI-DPI.md` §3): a face consistency issue at every DPI, not a resize artefact. Not touched
  here (out of scope, and it would change every screenshot).

## 6. Fixes made, and their verification

Working-tree changes (all in `app/`, no engine/ABI/token changes):

| file | change |
|---|---|
| `app/src/widgets.rs` | `fitted_label` added; `action_button` uses it with `room = width − lead − gap`; tests at `:449`, `:497` |
| `app/src/app/preview.rs` | `snap_to_pixels` + `picture_rect` added; used by `program_view` and `canvas_pane`; `canvas_pane` derives `scale` from the snapped rect; test at `:1309` |
| `app/src/app/dialogs.rs` | projector and source-projector draw the picture through `picture_rect` |

Verification run (debug only; no release build, no app launch):

| gate | result |
|---|---|
| `cargo check -p ferrous` | **pass** (`Finished` in 6.4 s) |
| `cargo test -p ferrous` | **pass: 432 passed, 0 failed** (429 existing + the three new tests below), after the two label tests were fixed to install the app's fonts — see the harness trap in §3 |
| `cargo clippy -p ferrous --all-targets --no-deps -- -D warnings` | **not completed**, and every attempt failed in another lane's file, not this task's: `ferrous-audio` (`cannot find type Buffer`), `ferrous-link` (`38 positional arguments … 32`), then `app/src/docks.rs:5427` (`ctx.run` does not exist; should be `run_ui`), and `ferrous-core` (`Transition::heap_bytes`). Earlier, when the dependencies compiled, the only app-crate lint was **pre-existing** `clippy::assertions_on_constants` at `app/src/filters_ui.rs:1020`. No clippy result exists for the three touched files yet. |
| `cargo fmt -p ferrous -- --check` | the three touched files pass `rustfmt --edition 2021 --check`; the package-wide check reports diffs **only** in `app/src/docks.rs` (another lane's uncommitted file, e.g. `:2413`, `:5384`). |

**The three new tests all ran and pass** (names as compiled):

1. `app::preview::tests::the_picture_rect_snaps_to_whole_pixels_and_keeps_the_canvas_shape`
2. `widgets::tests::an_action_label_uses_whole_sizes_and_elides_instead_of_squashing`
3. `widgets::tests::the_controls_minimum_fits_start_streaming_at_micro`

Clippy and the package-wide fmt still need a tree where `docks.rs` (and the dependent crates) are not
mid-edit; nothing in this task is known to be pending except those two gates. The 432-test run is the
green result for this task; later re-runs hit other lanes' live edits (`ferrous-audio` `failed` at
`crates/ferrous-audio/src/lib.rs:1712`, `docks.rs:5427`, `ferrous-core` `Transition::heap_bytes`), which
is why clippy and the package fmt have no verdict.

**Unverified after this audit (needs a screen):** the two visual claims — that the preview shimmer
during a drag is reduced by the snap, and that the Controls label no longer rubber-bands. The
geometry assertions above do not prove either.

## 7. Headless tests added

All three follow the existing `Context` + `run_ui` pattern (`app/src/layout.rs:991`,
`app/src/settings_ui/mod.rs:946`), so they run without a window:

```powershell
cargo test -p ferrous the_picture_rect
cargo test -p ferrous an_action_label
cargo test -p ferrous the_controls_minimum
cargo test -p ferrous the_controls_minimum -- --nocapture   # prints the measured label widths
```

- `app/src/app/preview.rs` — `the_picture_rect_snaps_to_whole_pixels_and_keeps_the_canvas_shape`.
- `app/src/widgets.rs` — `an_action_label_uses_whole_sizes_and_elides_instead_of_squashing`.
- `app/src/widgets.rs` — `the_controls_minimum_fits_start_streaming_at_micro` (also the measurement
  source for §3).

All three ran in the 432-test pass (§6). Any label test must install
`crate::fonts::definitions()` on its `Context`; without it the custom family is unresolved and the
fallback advances a fixed ~8 pt per character (the trap that made the first version of these tests
report 120 pt at both sizes, §3).

What they do **not** cover: the preview's actual resample (that is GPU/output, not layout), the
status-bar gap jitter (spec in §4), and anything about what the result looks like.

## 8. `[needs screen]` and open decisions

1. **Preview sharpness while dragging.** Compare, with `FERROUS_GPU_PREVIEW` on and off, panes at
   300 / 321 / 641 px: is the shimmer gone, and is the 64-px sharpness step still visible on the CPU
   path? If the residual resample is unacceptable, the options are a product decision:
   - draw the preview at its texture size (1:1) with a letterbox — crisp text, picture size steps in
     64-px increments and the pane has a black margin;
   - compose at the pane's exact width — 1:1 but the compose cost changes every frame (the reason
     for the quantise), and the engine's preview width is another lane's file;
   - accept it: the preview is a picture of the scene, not UI text, and every preview at a
     non-native size is resampled.
2. **Controls label.** Drag the Controls dock from its minimum outward, and below it: at the
   documented minimum the label should be **body** (it fits: 103.4 pt of 120), and dragging under
   ~125 pt should switch once to micro (96.6 pt), then elide — never a size between 11 and 12.
3. **Status bar.** Resize the window slowly across ~200 px and watch for the token gaps flickering by
   one pixel. If it reads as a defect, take the one-galley or snapped-x option in §4.

## 9. Repro aids

- `FERROUS_GPU_PREVIEW=0` forces the CPU-upload preview path (the 64-px quantum), `=1` the shared
  texture path; `FERROUS_PERF_LOG=1` / `FERROUS_GPU_STATS=1` log the preview rate and cost.
- `docs/archive/UI-DPI.md` §3 is the prior audit of integer/fractional font sizes and of the preview request's
  units; this document does not repeat its DPI findings, it corrects one conclusion: the preview
  request is 1:1 at *request* time, but the drawn rect is not the requested width, so the picture is
  resampled at draw time even when the request maths is right.
