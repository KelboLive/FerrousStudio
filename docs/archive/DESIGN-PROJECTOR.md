# Design: multiview and projectors

**Status:** design note, no code changed. Written against the working tree at HEAD `44e382c` (the engine
file was being edited concurrently for M2; line numbers are from that tree, and the symbol names in each
sentence are the stable anchor if a line has drifted).
**Config update:** `ferrous.multiview/2` now exists in `crates/ferrous-multiview-ffi`: the flattened-grid
`output` and display-indexed projector windows (`{display, fullscreen, label, tiles}`), with `/1` still
accepted and explicitly upgradeable. That is the **config half only** — the windows, grid compose,
per-target rings and preview rings described below are still missing (see `docs/archive/PARITY-MATRIX.md` O-10).
**Scope:** the window strategy, fullscreen per display, the multiview layout the FFI already computes,
the GPU budget for N projectors, and one recommendation with reasons.
**Read with:** [`DESIGN-STUDIO-MODE.md`](DESIGN-STUDIO-MODE.md) (the multi-target ring is a shared
prerequisite), [`GPU-BUDGET.md`](../GPU-BUDGET.md), [`PIPELINE-REBUILD-BRIEF.md`](PIPELINE-REBUILD-BRIEF.md)
P1-6/§7, `QT-DECISIONS.md` (removed with the Qt shell).

---

## 1. What exists today (verified in this tree)

### 1.1 Configuration and geometry are done; nothing renders

- `ferrous-multiview-ffi` owns `ferrous.multiview/1` (and now `/2`, see the config update above): a grid (auto or manual columns/rows, gap, margin,
  background, labels, safe area), tiles, and **projectors** (`crates/ferrous-multiview-ffi/README.md:36-181`).
  A projector is `{ id, target: scene|program|multiview, scene, display, fullscreen, window }`
  (`crates/ferrous-multiview/src/config.rs:110-117`; rules at `crates/ferrous-multiview-ffi/README.md:167-181`).
- `geometry_json(config, w, h)` returns integer `dest_rect`, `source_rect`, `uv`, `safe_rect` and
  `label_rect` per tile for **any** canvas size, with proven guarantees (no overlap, all rects inside,
  centred, deterministic — README:78-132). It is the single source of truth: "the renderer draws
  `dest_rect` with `uv` per tile and never recomputes the grid" (README:192-194).
- The Qt panel (`ui-qt/MultiviewPanel.qml`, `ui-qt/multiviewbridge.cpp`) edits that config and draws the
  geometry preview only. Its own header says so: "The P1-6 renderer … does not exist yet, and no
  projector window is opened" (`MultiviewPanel.qml:1-16`), and `docs/QT-UI-INVENTORY.md:64,171-173`
  records the same.
- Nothing calls the engine's multiview renderer from Qt: `crates/ferrous-ffi/include/ferrous.h` has no
  `ferrous_multiview_*` and no `ferrous_projector_*`; only the geometry cdylib exists.

### 1.2 The engine's "multiview" is a thumbnail strip, not a projector

`Engine::set_multiview(bool)` (`crates/ferrous-engine/src/lib.rs:2000-2004`) makes the loop render
**one scene at a time**, every 100 ms, at 360 px wide, through the *program* compositor, then CPU-read
it back and RGBA-convert it (`lib.rs:4675-4706`, `preview_rgba` at `ferrous-render/src/lib.rs:1242`).
`Engine::multiview_thumbs()` returns `Vec<PreviewFrame>`. The egui shell draws those thumbnails in its
own window (`app/src/app/mod.rs:1448`). That is a UI thumbnail path for the egui shell, not the
`ferrous.multiview/1` grid and not what the Qt panel previews.

### 1.3 The only real projector today is an egui viewport over the preview

- Program projector: `app/src/app/mod.rs` — an egui immediate viewport that draws the program preview
  texture scaled to fit, double-click toggles fullscreen, cursor hidden in fullscreen, Esc exits. It
  asks the engine for a picture "as big as this window shows it" (`note_preview_drawn`, `:2254`), which
  works because there is one consumer and one preview width.
- Source projector: `Engine::watch_source` + `source_view` (`lib.rs:2011-2023`) compose one item alone
  about 30 times a second and convert BGRA→RGBA per pixel for the UI (`lib.rs:4708-4767`);
  `app/src/app/mod.rs` draws it in a viewport.
- `U12`/`PERFORMANCE-AUDIT.md:70-75` records the cost: auxiliary compositions share the program
  compositor, "drain the program pipeline", and a live projector loses the pipelined read-back.

### 1.4 The shared preview ring and the airspace rules

- The engine owns a D3D12 shareable ring of **3 BGRA8 slots** for the **program** canvas only, with a
  per-slot fence, a generation, and a LUID (`crates/ferrous-render/src/shared.rs:112-145`,
  `:440-599`). Qt opens the NT handles on its D3D11 device, waits/signals the fence, samples it in a
  `QSGSimpleTextureNode`, and releases from `afterFrameEnd` (`docs/QT-DECISIONS.md:27-44`,
  `ui-qt/enginepreviewsource.cpp:141-197`). It is proven at DPR 1.25, with popups and floating windows
  over the video.
- Native child HWNDs (WebView2, VST3 editors, the child-HWND preview fallback) always composite **above**
  QML, so no QML popup can overlap them (`CLAUDE.md` gotchas; `QT-DECISIONS.md:42-44`).
- The ring is single-consumer today: `free_value = signal_value + 1` (`shared.rs:563-570`). Two windows
  on one ring is not expressible.

---

## 2. What OBS does

From `frontend/OBSProjector.cpp` and `frontend/Multiview.cpp` (audit reference in the brief;
**not re-verified in this repository**):

- A projector is a top-level window (or a fullscreen window on a chosen display) that shows one target:
  the program, a scene, a source, or the multiview grid. Each projector is an `obs_display` with its
  own swapchain, and the scene is rendered for it — OBS relies on the per-source `gs_texrender` cache so
  a source filtered once is not filtered again for preview + projector + multiview, but the scene
  composition itself runs per display.
- The multiview is a frontend window (`Multiview.cpp`) that draws each scene into a labelled cell and
  paints its own labels/chrome; it is not a program output.
- Right-click on a projector shows a menu (fullscreen, always on top, close); Esc leaves fullscreen.
- Projectors can be opened from the View menu and from a source's context menu.

Two things to copy: the per-window fullscreen/display behaviour, and "the grid renderer and the panel
preview agree" (we already have that guarantee in the geometry JSON). One thing not to copy: a
composition per display when several displays show the same canvas (see §5).

---

## 3. Window strategies

### 3.1 The options

| | A. Qt window + engine ring **(recommended)** | B. Engine-owned wgpu surface | C. Qt child-HWND D3D11 swapchain |
|---|---|---|---|
| Who owns the window | Qt (`Window`/`QQuickView`) | the engine (needs `raw-window-handle` + `create_surface` + a present path on the render thread) | Qt creates it, a `D3DRenderer` presents into it (`ui-qt/d3drenderer.cpp:248-267` exists today for the preview fallback) |
| What it samples | the shared ring, in a `TextureItem` | the compositor's canvas texture, drawn by a present pass | the shared ring, in a D3D11 shader |
| QML over the video | **yes** (labels, tally, context menu, popups) | no (native surface above QML) | no (native child above QML) |
| Fullscreen per display | `Window { screen; visibility: FullScreen }` | engine must implement display enumeration/fullscreen | Qt can, but the child HWND still has to be resized/positioned by hand |
| New engine dependencies | none | windowing + surface + swapchain, and a present path that must not block the render thread | a second presentation implementation in the shell |
| Ring/fence protocol | reused exactly as the program preview | not used | reused |
| Cost per frame | the window's normal paint (Qt samples the texture) | a present blit | a D3D11 draw into a swapchain |
| Risk | low (proven path) | high (new device/window ownership, airspace, DPI) | medium (duplicate presentation, airspace, DPI/focus bridging) |

### 3.2 Recommendation: A is the product path; C is the fallback

**Ship Qt windows that consume engine-published rings.** Reasons:

1. **The consumer already exists and is verified.** `SharedPreviewController` + `EnginePreviewSource` +
   `TextureItem` open the NT handle, wait on the fence, draw, signal free and re-open on a generation
   change (`enginepreviewsource.cpp`), including after a device loss (M2 stage 4/5). A projector window
   is the same controller with a different target.
2. **Window, display, DPI, fullscreen, focus and Esc are Qt's job, and Qt does them correctly.** Option
   B would reimplement all of it in the engine for no pixel gain.
3. **No airspace.** A projector is a video window, but a *multiview* projector wants labels, a tally
   border, a safe-area toggle and a right-click menu. With A those are ordinary QML; with B or C they
   are impossible over the video.
4. **No new pass in the render thread.** The engine's job is one compose per *distinct target* and a
   texture hand-off it already knows how to do; presentation stays in Qt's RHI, which is already paying
   for the preview window's paint.

Option C is the fallback if the QSG path fails on a user's driver (the preview already has that
fallback: `root.nativeFallback`, `ui-qt/Main.qml:189`). Keep it as a diagnostic, not the product.
Option B is rejected: it duplicates windowing and puts a present on the render thread, and it would
still need the shared texture for the floating Qt preview.

### 3.3 What the engine must publish

| Target | Compose | Ring |
|---|---|---|
| `program` | the existing program compose (no extra work) | the existing ring, `consumers = N` (preview window + projectors) |
| `scene:{name}` | one compose of that scene at canvas size, at the projector's fps | its own ring |
| `multiview` | one grid compose at the projector's output size (§4) | its own ring |
| `source:{id}` | the existing `watch_source` path (CPU RGBA today) | out of scope for v1 (see §10.3) |

The ring allocation stays at **canvas size** (the compositor's base), and Qt scales to the window's
device pixels. That is deliberate: composing at each projector's size would need a resize per window
(`Renderer::set_canvas_size` fails while an encoder/ring is attached,
`ferrous-render/src/lib.rs:226-248`), and a second compose at another size. Scaling in the Qt scene
graph is the same sampling the program preview already does and adds no engine pass.

This needs the **multi-target ring set and the consumer count** described in
[`DESIGN-STUDIO-MODE.md`](DESIGN-STUDIO-MODE.md) §3.2. Without the consumer count, the first phase can
ship with **one ring per window** (a copy of the program canvas into each projector ring, or a compose
per scene projector); the cost difference is in §5 and the ABI is smaller. Recommended order: build the
ring set + consumer count once, then every feature (studio, vertical, projectors) uses it.

---

## 4. Multiple displays and the multiview grid

### 4.1 Fullscreen per display

- `projectors[].display` is the shell's display id or `null` for the default
  (`README.md:177-181`). Qt maps it to `Screen` by name (the config already stores a string; the bridge
  can offer a combo of `Screen.name`), then `Window { screen: target; visibility: Window.FullScreen }`.
- `fullscreen: true` ignores `window` (README:177). `false` uses `window {x,y,width,height}` clamped to
  ≥160×90 and ≤16384 (validated by the FFI).
- **Display removal / change**: if the configured screen disappears, fall back to a windowed projector on
  the primary screen and report it in the panel's status line; never silently fullscreen on another
  display. Re-apply on `Screen` add/remove signals.
- Fullscreen chrome: hide the cursor while fullscreen, Esc leaves fullscreen, right-click opens a QML
  menu (fullscreen, close), and the window is `flags: FramelessWindowHint` in fullscreen. This mirrors
  the egui projector's interactions (`app/src/app/mod.rs`) without the egui viewport.
- **Do not** implement "always on top": `ferrous.multiview/1` has a strict field whitelist
  (`unknown_field`, `crates/ferrous-multiview/src/validate.rs:71-91`), so a new projector option needs a
  schema bump (`ferrous.multiview/2`, accepting `/1` as a subset) or a separate projector-settings JSON.
  Decide before adding options; do not smuggle fields into the renderer.
  **Resolved for this step:** `ferrous.multiview/2` exists and accepts `/1`; it carries the flattened-grid
  `output` and projector windows `{display, fullscreen, label, tiles}`. `always_on_top` and a per-projector
  `fps_cap` are deliberately **not** fields yet — add them to `/2` only together with the renderer that
  honours them.

### 4.2 The multiview grid

The geometry JSON is the contract; the renderer must not recompute it (README:192-194). Two ways to
compose the grid:

| Way | Passes | Notes |
|---|---|---|
| **Flatten + per-tile scissor** (recommended) | 1 compose at the grid size | every tile scene's items are drawn with an affine transform into their `dest_rect`, scissored to it; tiles never overlap (a proven guarantee). Geometry is exactly the geometry JSON; **resampling differs** from compose-then-scale because each item is scaled once, at tile size |
| N composes + placement | N composes at canvas size + N draws | pixel-identical to "compose the scene at canvas size, then place the picture" (the panel's mental model), but pays canvas-size fill per tile (N× at 4K) — the cost P1-6 exists to remove |

Flatten is recommended because the fill difference is the whole point of P1-6, and one resample is not
worse than two. It is a visible change from the panel's current placeholder and from a per-scene
compose, so it needs the visual review in AC-4; the geometry (where each tile is, what part of the scene
shows) is identical either way, which is what the FFI guarantees.

Flattening needs two small engine additions:

1. **The transform.** `Renderer::scale_transform` only maps base→compose size uniformly
   (`ferrous-render/src/lib.rs:221-224`), so the grid needs a per-layer transform
   `scale = tile_rect / base` plus a translate to `dest_rect.x/y`, and for `cover` a source crop derived
   from `uv` (`Transform.crop`, `crates/ferrous-core/src/scene.rs:198-200`; the compositor already
   crops).
2. **The clip.** Item transforms may place items past the canvas edge; a per-scene compose clips at the
   canvas, a flattened compose would spill into the neighbouring tile. The grid therefore needs a
   scissor per tile. The compositor already sets scissor rects for damage runs
   (`gpu.rs:4850`, `4913`, plan at `:4187-4211`), so this is an extension of an existing path (draw
   each tile's layers inside `set_scissor_rect(dest_rect)`), not a new pipeline.

The grid compose itself should run with damage tiles and the static prefix off (the tile set is not one
scene's layer list, so both would thrash exactly as they do during a transition).

Details that make it correct:

- **Sources**: every tile scene's sources must run. The loop already has this pattern: the multiview
  extends the "needed" set for source sync (`lib.rs:3835-3840`); do the same for the configured tiles
  instead of "every scene".
- **Nested scenes** inside a tile still go through `compose_nested` (CPU, transparent) and arrive as a
  layer; fine.
- **Labels/safe areas/muted**: draw them in the Qt window from `label_rect`, `safe_rect` and
  `empty_cells`. The engine has no text/font renderer (text exists only as a rasterised source,
  `crates/ferrous-capture/src/text.rs`), and labels are UI chrome, not program pixels. This also keeps
  the grid canvas byte-identical to what another consumer would see.
- `tiles[].muted` is documented as "passed through for the audio side" (README:68) and is unused today.
  OBS's multiview has per-source meter overlays rather than a separate mix, so multiview audio is **out
  of scope**: do not invent a second audio master. If meters are wanted, they are Qt meters from the
  existing mixer channels, not a new engine mix.

---

## 5. GPU budget for N projectors

**Unmeasured as of this note**; the arithmetic below is the design input, the `GPU-BUDGET.md` §3
protocol is the gate. The classification is **needs-proof / product decision**: projectors are a new
consumer of pictures, so "no new pass" cannot be claimed — but most of the *supporting* work (U12:
hidden views, per-display redraws, read-backs) is on the allowed list (`GPU-BUDGET.md:66`).

Let `C` be a canvas-size BGRA slot write, `R` a ring of 3.

| Projector type | Extra composes per frame | Extra copies per frame | VRAM |
|---|---|---|---|
| program, shares the program ring (`consumers = N`) | 0 | 0 | 0 |
| program, own ring (no consumer count) | 0 | 1 × `C` (copy canvas → slot) | `R` = 23.7 MiB @1080p, 94.9 MiB @4K |
| scene, its own ring | 1 scene compose at canvas size, at the projector's fps (default 30) | 0 (compose directly into the slot) | `R` |
| multiview, its own ring | 1 grid compose at the projector's output size | 0 | `R` at the grid size |

Rules that keep it bounded:

1. **Only while the window is visible.** A projector that is minimised, occluded (platform-reported) or
   closed stops its compose and its publication; the ring is disabled and retired. That is U12 and it is
   the difference between "N canvases forever" and "N canvases while watched".
2. **Per-projector fps cap** (default 30; the config does not carry it today — see §4.1 on the schema
   bump). The program ring's producer runs at the program rate; a 30 fps projector re-publishes at 30
   or skips slots.
3. **One ring per target**, not per window (the consumer count). Two displays showing the program cost
   one compose and one ring, not two.
4. **No read-back.** The Qt window samples the ring; the engine never returns the picture to the CPU for
   a projector.
5. **Idle stays idle.** With no projectors open, the compose count and the read-back count are identical
   to a build without this feature (a counter test, AC-3).

At 1080p a scene projector is therefore "one extra scene compose per frame at 30 fps". At 4K it is 4×
that fill; if the owner needs 4K canvas + 1080p projectors, compose the projector target at the
projector's size instead (a separate target size, not the program compositor — the same shape as
`Nv12Plan::Scaled` but for a ring). That is deliberately left as a phase-2 measurement.

---

## 6. FFI (proposed, additive)

Nothing exists today. Proposed, all `struct_size`/null-guarded, no ABI bump:

```c
/* The projector list as configured (validated by ferrous-multiview-ffi), plus the resolved
   display/window for each: {"schema":"ferrous.multiview/1","projectors":[...]} */
FerrousCode ferrous_projector_config_json(struct FerrousEngine *handle, char **out);

/* Apply a projector config: which targets to publish and at what rate. The engine validates it
   with the same crate the panel uses and returns FERROUS_E_INVALID with the field path. */
FerrousCode ferrous_projector_set_config(struct FerrousEngine *handle, const char *config_json);

/* Runtime state per projector: {"id","target","publishing":bool,"generation":n,"fps":n,
   "width","height","error":null|"..."} */
FerrousCode ferrous_projector_state_json(struct FerrousEngine *handle, char **out);

/* The target-aware publication calls from DESIGN-STUDIO-MODE.md §3.2:
   target = "program" | "preview" | "scene:<name>" | "multiview:<projector-id>". */
FerrousCode ferrous_preview_shared_enable_target(struct FerrousEngine *handle,
                                                 const char *target,
                                                 const FerrousSharedPreviewConfig *config);
FerrousCode ferrous_preview_shared_acquire_target(struct FerrousEngine *handle,
                                                  const char *target,
                                                  struct FerrousSharedPreview *out);
```

Why a config call and not per-projector start/stop: the panel already treats the projector list as
config, and the engine must know the whole set to decide "one ring shared by two windows" and "which
scenes must run". A per-window call would duplicate that bookkeeping.

The **multiview geometry** stays in `ferrous-multiview-ffi`; the engine receives the same config JSON
and calls the same crate for geometry — it must not grow a second grid implementation
(README:15-17, 192-194).

---

## 7. Invariants and what would violate them

| §7 invariant | How this design keeps it | What would violate it |
|---|---|---|
| Render thread never blocks | composes are recorded; publication is a ring signal; Qt waits on its own side | waiting for a projector's window to be ready, or for its previous frame |
| Bounded queues | one slot per target, overwritten; a slow window just misses frames | a frame queue per projector |
| Fences, not sleeps | ring signal/free, with the consumer eviction rule | `sleep` to pace a 30 fps projector instead of publishing on every Nth frame |
| Read back only what is needed | **no** read-back for projectors | the current source-projector BGRA→RGBA conversion for a projector (`lib.rs:4746-4752`) |
| Idle stays idle | hidden/closed projectors stop composing and publishing | composing every configured projector whether or not a window exists |
| GPU preview stays on the GPU | every pane is a ring texture | falling back to CPU frames for a projector |
| Same-LUID encoder | projectors never feed encoders | publishing a projector target to an output |
| CPU fallback still matches | CPU compositor can compose the same targets; the ring is unavailable, so the Qt window shows the "unsupported" notice rather than a black rectangle | a projector that assumes D3D12 |
| One composition feeds all outputs | the program composition is unchanged; projectors are *consumers*, not producers | composing the program again for a projector |
| Capture copies only accepted frames | untouched | — |

Airspace: because option A is QML, there is no native child over the video, so a projector can show a
context menu, a "no signal" notice, a tally border and labels. The only native child in a projector
would be a WebView2 source *inside* a scene, which is already a program-composition problem (the browser
source is composited into the engine canvas, not a child HWND).

---

## 8. Acceptance test

**AC-1 — program projector parity.** A Qt projector at 1920×1080 showing the program: a screenshot of
the projector window and the program preview are pixel-equal after scaling (SSIM ≥ 0.999, or exact when
no scaling). Double-click → fullscreen on the configured display; Esc → windowed; cursor hidden while
fullscreen.

**AC-2 — two displays, one target.** Two projector windows on the program, on two screens: both show
the same frame within one frame (fence-bounded), the engine publishes **one** ring (`generation` equal in
both state entries), and `PipelineCounters` shows 0 extra composes and 0 extra copies.

**AC-3 — idle and hidden.** Close all projectors: compose passes, read-backs and VRAM return to the
no-projector baseline (counters after a 10 s settle; VRAM within ±2 %). Minimise a projector: its
compose and publication stop (`projector_state_json.publishing == false`).

**AC-4 — multiview geometry.** For 1, 2, 3, 4, 9 and 16 tiles at 1920×1080 and 1080×1920, with a test
pattern (distinct solid colours per scene) probe each tile at its `dest_rect` corners and centre and
assert the colour at each tile belongs to that tile's scene, that tiles do not bleed into one another,
and that `empty_cells` show the configured background; compare the composed grid's rectangles against the
geometry JSON (equal integer rects). Do not assert SSIM against a per-scene compose: the recommended
path resamples once at tile size (§4.2), so a visual review with real scenes is the quality check.

**AC-5 — scene projector.** A projector on a scene that is not the program shows that scene, keeps its
sources running (not the whole collection), and does not change the program picture; switching the
program does not disturb it.

**AC-6 — device loss.** `FERROUS_FORCE_DEVICE_LOSS` with two projectors and a studio preview open, 10
cycles: every window re-acquires the new generation, no black frames beyond the recovery banner, VRAM
and handle count back to baseline ±2 %, retired rings pruned.

**AC-7 — budget table.** `gpu-probe.ps1` for 0 / 1 / 2 program projectors and 1 multiview projector:
3D, Copy, VideoProcessing %, VRAM, frame time, missed frames (60 s each, four states per
`GPU-BUDGET.md` §3). Put the table in the PR.

---

## 9. Effort (agent-hours, estimate)

| Work package | Hours | Depends on |
|---|---|---|
| Multi-target ring set in `GpuCompositor` + target-aware `record()` | 14–18 | shared with studio |
| Consumer-count ring + eviction + ABI fields | 10–14 | ring set; shared with studio |
| Engine: projector registry, config validation via `ferrous-multiview-ffi`, per-target compose scheduling, visibility gating | 18–24 | ring set |
| Grid compose (affine helper, uv→crop, source sync for tiles) | 14–18 | multiview FFI (exists) |
| Scene projector compose + fps cap | 8–10 | registry |
| FFI: `projector_config_json/set_config/state_json`, target-aware enable/acquire, header, tests | 10–12 | ring set |
| Qt: projector windows (windowed/fullscreen per display, Esc, cursor, context menu, display removal), wiring to the ring controllers | 18–24 | FFI |
| Qt: multiview panel "Open projector", labels/safe areas from geometry | 10–12 | grid |
| Tests/measurements/`--verify`/docs | 12–16 | all |
| **Total** | **114–148** | ~3.5–4 agent-weeks |

Against the parity matrix: P-03 (multiview, 60–110 h) plus P-04 (program/source projectors, 40–60 h)
covers the same ground; this total is that work with the multi-target ring set counted once here rather
than split across rows, and with the source projector left out of v1 (§10.3).

Phase 1 (program + scene projectors, one ring per window, no consumer count) is roughly 60–75 h and
delivers the visible feature; phase 2 (consumer count, multiview grid) is the rest. Do not start the
grid before the ring set exists.

---

## 10. Open questions

1. **Owner decision:** which projector targets are in scope for the beta — program only, program + scene,
   or the full set? Every target is a new compose in §5.
2. Config schema: add projector options (`fps_cap`, `always_on_top`, `border`) as
   `ferrous.multiview/2` (accepting `/1`) or a separate JSON? Today unknown fields are validation errors
   by design (README:53-55), so this must be decided before the panel grows controls.
   **Resolved:** `/2` (accepting `/1`) is in `crates/ferrous-multiview-ffi`, with `output` and
   `{display, fullscreen, label, tiles}` projector windows. The options listed here are still open for
   whenever the renderer can honour them.
3. Source projector (one source alone, no scene) — keep the existing CPU path and show it in a Qt
   window by converting to a ring (a small GPU copy from the source texture), or leave it to the egui
   shell? Recommendation: leave it out of v1; it is the only target that would need a per-source GPU
   publication.
4. Does the multiview projector need its own audio meters (Qt meters from the mixer, no engine mix) in
   v1? The `muted` field is currently unused.
