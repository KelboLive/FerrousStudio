# Multiview: the live grid, measured and decided

**Status:** design of record for the live grid (P1-6), with the tier-(a) plumbing that could be
shipped today. Every number below is either taken from a named measurement in this tree or is
integer arithmetic reproduced by `ferrous_multiview_sheet_json` (see §7).
**Base:** `ui/modern-shell`, 2026-12-07.
**Read with:** [`../../BEYOND-OBS.md`](../../BEYOND-OBS.md) B3/B4, [`../../GPU-BUDGET.md`](../../../GPU-BUDGET.md)
(binding), [`../../PIPELINE-REBUILD-BRIEF.md`](../../PIPELINE-REBUILD-BRIEF.md) §6/§7,
[`../../DESIGN-PROJECTOR.md`](../../DESIGN-PROJECTOR.md) §4.2/§5 (the flatten rule and the
needs-proof classification), [`../../MEASURE-PROJECTORS.md`](../../MEASURE-PROJECTORS.md) (the
harness the grid must join, and §7's measured rows).

---

## 0. Verdict in one table

| Tier | What a tile shows | Extra engine work while the dock is open | Extra work when the dock is closed | Verdict |
|---|---|---|---|---|
| **T0** (found in the code, cheaper than (a)) | the programme canvas, sampled by the UI straight from the existing program ring | **0 composes, 0 copies**; N quads in the dock | 0 (ring ownership withdrawn) | **blocked by the shell, not the engine** — needs a second program-ring consumer and a QML texture item (§5.1). Cost is the lowest of all tiers. |
| **(a)** | one tile-size programme picture, drawn into every tile | 1 picture per due frame at tile size (57 600 px at 320×180, 129 600 at 480×270 for a 1080p canvas) + ≤1 dock-area of UI fill; one small read-back **only if** the shell cannot take a texture | 0 (opt-in off, no ring, no pass) | **shippable plumbing, near-zero product value on its own**: every tile shows the same scene, so a labelled N-up grid would lie about N−1 tiles. Implement it as the measurement floor, not as the feature. |
| **(b)** | the source selected *for that tile*, each composed alone at tile size | N tile-size composes per due frame (or 1 per tile per cadence slot) | 0 | **the first shippable "live grid"**. Needs the engine to compose an arbitrary item alone at a size it does not own today (`watch_source` is one item, canvas size, CPU RGBA). |
| **(c)** | the *scene* named by that tile, exactly as the projector would show it | 1 scene compose per distinct tile scene per due frame, into a per-scene target ring; the sheet is a montage of those rings | 0 | **parity with the panel's model**, but it needs the scene-target ring set (`DESIGN-PROJECTOR.md` §5) and `force_base` discipline. Largest VRAM and the only tier that can regress the program compose. |

The ordering the code supports is **T0 → (b) → (c)**. Tier (a) is not on that path as a product
state; it is the budget proof and the plumbing (one picture, N placements), which (b) and (c) then
reuse verbatim.

**Under `GPU-BUDGET.md` the grid is a new consumer of pictures, not an optimisation.** T0/(a)/(b)/(c)
all add GPU work in a state a user can reach (dock open, content moving). The only acceptable form is
the one the vertical ring and the projectors already use: **default off, on only while a visible dock
holds it, measured before/after, with the table in the PR** (`GPU-BUDGET.md` §2 "needs proof",
`DESIGN-PROJECTOR.md` §5, `MEASURE-PROJECTORS.md` §6). Nothing here may be turned on by a config file
or at startup.

---

## 1. What the grid shows today, and where "live" stops

### 1.1 The Qt dock draws a schematic, and says so

| Claim in the code | Where |
|---|---|
| The canvas is a geometry schematic; the P1-6 renderer "still does not exist (no engine grid compose)" | `ui-qt/MultiviewPanel.qml:13-19` |
| The header chip is literally `"grid schematic"` | `ui-qt/MultiviewPanel.qml:394-400` |
| A tile is a coloured `Rectangle` with the scene *name* and fit *as text* — no picture | `ui-qt/MultiviewPanel.qml:597-754` (the picture rect at `:623-658` is a 10 % accent wash) |
| Projectors are real, but only on the program ring; `scene`/`multiview` targets are refused with the engine's reason | `ui-qt/MultiviewPanel.qml:1324-1339`, `docs/archive/wip/ui-parity/PROJECTOR-OUTPUT.md` §1 |
| The engine ABI has no multiview/grid call at all | `crates/ferrous-ffi/include/ferrous.h` (no `ferrous_multiview_*`; targets `program`/`preview`/`vertical` only) |

So the dock can edit `ferrous.multiview/1|2`, validate it, and draw exact integer rectangles from
`ferrous_multiview_geometry_json` (`crates/ferrous-multiview-ffi/src/lib.rs:269-318`) — but not one
tile carries a pixel of the engine's picture.

### 1.2 The engine *does* have a thumbnail generator, and the Qt shell does not use it

`Engine::set_multiview(bool)` composes **one scene at a time**, every 100 ms, at 360 px wide, on the
program compositor, then CPU-converts it to RGBA and stores it per scene index
(`crates/ferrous-engine/src/lib.rs:5693-5726`, API at `:2422-2431`). The egui shell draws those
thumbnails in a separate viewport (`app/src/app.rs:966-995`, `:2495-2613`).

Three reasons it is not the answer, in order of importance:

1. **It forces the program compose back to the base size.** `shared.multiview` is in the
   `force_base` list (`crates/ferrous-engine/src/lib.rs:4751-4762`), so switching it on turns
   P0-6's 1280×720 compose into a 1920×1080 (or 4K) compose. That is exactly the interaction
   `MEASURE-PROJECTORS.md` §5 finding 1 records for an eager ring (the `prewarm=true` variant
   composes at 1920×1080 instead of 1280×720 and doubles the read-backs); in the held-projector
   rows the forced base compose plus the studio stand-in's read-back dominate a work mean of
   **5.04 ms against `light`'s 2.28 ms**, while the projector's own compose is 0.025 ms. A dock
   that only wants 320×180 thumbnails must not pay for that.
2. **It is a CPU read-back per thumb.** `preview_rgba` downscales on the CPU after a compose at the
   compositor's size (`crates/ferrous-engine/src/lib.rs:5708`), i.e. it reads the picture back and
   shrinks it in RAM; the GPU budget's "read back only what this frame needs" (§7.4) is better
   served by a pass that renders at the size the UI shows.
3. **It is a scene carousel, not the grid.** 100 ms round-robin means a 9-tile grid refreshes each
   tile once per 900 ms; tiles are keyed to *scene index*, not to `tiles[].scene`, and there is no
   `ferrous_engine_multiview_*` export, so Qt cannot call it without a new ABI anyway.

The pattern worth keeping is only its **gating**: a boolean the shell sets from dock visibility
(`app/src/app.rs:968`).

### 1.3 What "live" needs, concretely

For the dock to draw pictures at the cadence it already runs at:

1. One picture per tile at the tile's *display* size (not the 1080p canvas), so a ~90 px tile in
   the default 300 px tab (or ~190 px in a 600 px dock) is not a 20:1 minification of a 1080p
   texture (shimmer — `docs/BENCHMARKS.md`'s SSIM reasoning is the same argument at the encoder).
2. A cadence tied to the ring, not a new timer: the dock's canvas is 16:9 and repaints when the
   scene-graph frame is asked for. `PREVIEW-CADENCE-ATTEMPT.md` attempt 3 is the rule
   (`docs/GPU-BUDGET.md` §5): paints ≤ ~1.15 × the ring's publish rate, and no item calls
   `update()` on its own timer.
3. A gate the user can sit in for an hour: closed/hidden/covered ⇒ zero composes, zero read-backs,
   counter-identical to a build without the feature (`DESIGN-PROJECTOR.md` AC-3).
4. Static tiles reuse: an unchanged scene's tile is the same picture (B4's memo shape, §6 item 3).
5. No new ad-hoc renderer: the rectangles are `ferrous_multiview_geometry_json`'s, and the sheet
   placement is `ferrous_multiview_sheet_json`'s (§7) — `DESIGN-PROJECTOR.md` §4.2: "the renderer
   must not grow a second grid implementation".

---

## 2. The engine facts that bound every tier

| Fact | Where | Consequence |
|---|---|---|
| Two main-renderer targets exist (`program`, `preview`), the vertical one belongs to the vertical renderer; `SLOTS = 3` | `crates/ferrous-render/src/gpu.rs:27-66`, `:41-48` | A per-scene/per-grid ring is a **new target variant** (enum, `as_str`, `FromStr`, `ALL`, `SLOTS`, every `[_; CanvasTarget::SLOTS]` array) — not append-only. |
| A ring is allocated at the compositor's canvas size | `gpu.rs:996-1039` | A 320×180 ring needs a second compositor at 320×180, or a scaled publish. A second compositor duplicates the source-texture cache (every source uploaded twice) — rejected (§4.3). |
| A ring request sets `any_shared_wanted` ⇒ `force_base` | `crates/ferrous-engine/src/lib.rs:4751-4762`, `compose_size` `:357-374` | Any tier that publishes a ring must not be the *only* thing keeping the canvas at base size; and the grid target itself must be composed at the grid size, not by shrinking the program. |
| A target nobody holds composes one frame, then nothing | `preview_target_due` `lib.rs:4033-4041` | "Configured but not displayed" is already free — the gate exists; reuse it. |
| The preview side render has its own memo (B4) | `gpu.rs:88-109` (`SideMemo`) | A still staging scene reuses its published slot: this is the pattern a static tile must copy (§6 item 3). |
| A tile composite pass is a full draw, no prefix, no damage tiles | `gpu.rs:5978-5981` (`record_side`) | Do not expect B3/B4 to save the grid anything; the grid is N independent pictures. |
| The program can be composed at a *smaller* size than base (P0-6) | `compose_size` `lib.rs:347-374` | A tile pass over the already-composed canvas is a **scale of the existing picture**, not a second compose — cheaper than composing the scene again at tile size. |
| UI preview pass = one pass, area-averaged ≤4×4 taps, RGBA out | `gpu.rs:6485-6526` (`PreviewPass`) | The cheapest tile picture that already exists: give it a second instance at tile size. |
| Two consumers need one fence per consumer; a second lease moves consumer indices | `ui-qt/textureitem.cpp:636-646`, `ui-qt/enginebridge.h:389-419` | A second `TextureItem` on the program ring is **not** safe today; a new consumer must join through the owner set with its own count. |

---

## 3. Cost model (the arithmetic this design is decided on)

Let `P(w,h) = w × h` pixels, and take the measured numbers from this tree:

| Symbol | Value | Source |
|---|---|---|
| `G_prog` | **0.02 ms** compose GPU mean, 1080p, `light` (0.03 for `multiview`, i.e. noise) | `MEASURE-PROJECTORS.md` §7 table |
| `G_side` | **0.022–0.026 ms** a 1280×720 distinct-scene side compose (studio/projector target), **0.0246 ms** at a 1920×1080 preview | `MEASURE-PROJECTORS.md` §7 (`preview GPU` column), `docs/archive/wip/perf/RESULTS-PERF-BATCH.md` (studio row) |
| `G_vert` | **0.76 ms/frame** at 30 fps (1.51 ms before the rate gate) | `GPU-BUDGET.md` §2 (vertical ring row) |
| `W_light` | **2.28 ms** render-loop work mean, `light` on this machine | `MEASURE-PROJECTORS.md` §7 |
| `W_gate` | six-scene work means **2.28 / 4.70 / 6.50 / 0.79 / 0.84 / 0.80 ms** (`light / heavy / 4k / static / filters / encode`), damage **3.61–3.63 %** of tiles, compose GPU **0.01 ms** | `MEASURE-PROJECTORS.md` §7, `RESULTS-PERF-BATCH.md` (`pipeline-budget` PASS) |
| `D_tile` | **2.7 %** of 32 px tiles redrawn, compose GPU **0.006 ms** (B3) | `BEYOND-OBS.md` §8 B3 |
| `N_base` | 2 073 600 px = 1920×1080 — the size `G_prog` was measured on (`light` has a 1080p output, so it composes at base) | `MEASURE-PROJECTORS.md` §7, `compose_size` |
| `N_prog` | 921 600 px = 1280×720 — P0-6's compose size for a **4K** base with a 1080p output | `compose_size` + `render_bench` |
| `N_dock` | ~204 000 px = a 600×338 dock canvas (16:9 in a 300 px tab) | `MultiviewPanel.qml:530-537` |
| `N_tile` | 57 600 px = 320×180 | this design's tile |

Per-frame GPU fill added by each tier, with the dock open and content moving:

```
T0   = N_dock × (one UI sample per tile, summed over the grid)          ≈ 1.0 × N_dock
(a)  = P(tile_w,tile_h) + N_dock                                        ≈ 0.03 × N_base + 0.10 × N_base
(b)  = k × P(tile_w,tile_h) + N_dock      (k = tiles with a source)      ≤ 0.03 k × N_base + 0.10 × N_base
(c)  = Σ_scenes N_base + N_dock           (canvas-size compose per scene ring, at the grid's cadence)
       at 30 fps on a 60 fps loop: +0.5 compose/frame per distinct scene ring
```

Read against the measurements:

- **`(a)`'s engine pass is smaller than the noise floor of the counter.** 57 600 px against the
  2 073 600 px pass `G_prog` was measured on is 2.8 % (6.25 % of P0-6's 1280×720 compose); if
  `G_prog` is 0.02 ms then a proportional 320×180 pass is ≈ 0.0006 ms — and the same fraction of the
  0.0246 ms 1080p side compose is ≈ 0.0007 ms. Both are well under the `±2 pp` per-run noise
  `GPU-BUDGET.md` §2 records for the vertical ring, and under the timestamp's resolution on this
  machine (`compose GPU 0.01 ms`, `RESULTS-PERF-BATCH.md`; `0.01–0.03 ms`,
  `REBUILD-PROGRESS.md` GPU attribution). **So a measured "delta" larger than ~0.005 ms of compose
  GPU on tier (a) is not the tile pass** — it is something else (a forced base compose, a second
  read-back, a ring that is kept open, a second compositor's uploads).
- **`(c)` is the only tier that can move the program compose.** One scene ring at canvas size is
  `G_side` (≈0.025 ms) *plus* the `force_base` interaction: if the ring is enabled while a 4K base
  would otherwise compose at 1280×720, the program pass grows from 921 600 to 8 294 400 px
  (+800 %), and even at a 1080p base it moves from the P0-6 shape back to base. That interaction
  (with a CPU read-back beside it) is what dominates the held-projector rows' 2.28 → 5.04 ms work
  mean, and it is 100× the side compose it was supposed to cost.
- **`(b)`'s N composes are the tier that needs a per-tile cadence.** 9 tiles × 57 600 px × 60 fps
  = 31 Mpx/s, which is 15 program passes per second of extra fill at 1080p (0.03 × 9 = 0.25
  program passes per frame) but it must be capped by the grid's own 30 fps gate, not run at the
  render loop's rate. `(b)` also needs each tile's source to *run* at tile size,
  which means the source-side work (capture upload, browser decode) now happens for the dock even
  when that scene is not live — the honest first question of tier (b) is "does the user want the
  sources of off-air scenes running?", which is exactly what the egui multiview does today
  (`app/src/app.rs:1270`, hover text: "Starts the sources of scenes that aren't live while it's
  open.").

### 3.1 What the numbers say about the ceilings

- A tier whose *engine* delta is one tile-size pass cannot be distinguished from zero by
  `nvidia-smi` at 1 s granularity; the decision must rest on the engine's own timestamp
  (`EngineStatus::gpu_ms` / `preview_gpu_ms`-style per-pass) plus `compose passes/frame` and
  `readbacks/frame`, and on the Qt window's presents (`--bench`, §5.3).
- The one number that *can* regress visibly is the **UI's** fill: the dock canvas is ~204 000 px
  and the window composites each painted frame. Tier T0/(a) therefore add at most ~0.1–0.2 of a
  program pass of window fill (plus, for (a), a 6.25 % tile pass) — the same order as the preview
  pane's own paint. That is acceptable only while the dock is visible, which is why the gate is the
  first acceptance item.

---

## 4. The ladder, implemented honestly

### 4.1 T0 — proxy the program ring into the tiles (found in the code; cheapest)

**What it is.** The program canvas is already published as a 3-slot BGRA8 D3D12 ring
(`crates/ferrous-render/src/shared.rs`, `gpu.rs:985-1039`). A tile that shows the programme can be
a QML quad sampling that texture at the tile's `dest_rect` — "scaled copy per tile" performed by
the UI's own sampler, with **zero** new engine composes and zero new engine copies.

**Cost model.** `T0` above: no engine change at all; N quads of dock-area fill. VRAM: 0 extra while
the Preview dock (or a projector) already owns the program ring, 23.7 MB at 1080p when the multiview
dock is the ring's only owner and opens it (3 BGRA8 slots, `DESIGN-PROJECTOR.md` §5).

**What blocks it.** Not the engine: the shell's consumer protocol. `TextureItem` takes *one* lease
at a time and derives its consumer index from the live lease count, so a second item on the same
generation would move the first item's index under it (`ui-qt/textureitem.cpp:636-646`); the
Preview pane therefore asks the ring for two consumers (`enginebridge.h:413-419`) and the projector
lane added an owner set for exactly this case (`enginebridge.h:389-407`, `ProjectorRing`). A
multiview consumer is a **third owner** with one painting lease, and the shell caps a generation at
4 (`kMaxConsumers`, `enginebridge.h:409-411`) — one Preview pane (2) + projectors (N) + multiview
(1) can exceed it, so the cap becomes the design constraint.

**Falsifier.** T0 adds no engine work at all, so nothing in the engine may move: `compose
passes/frame`, `canvas copies` and `readbacks/frame` stay identical with the dock open, minimised
and closed, and only the window's presents change. A `compose passes` rise means the shell asked
for a ring the program was not already composing for (a real possibility: with the Preview dock
closed, T0 opens the program ring where nothing else did); a `readbacks` rise means the picture
went to the CPU.

**Resolution for this tree.** T0 is the right first product tier *if* the shell work is scoped with
it (new owner bit + a `MultiviewTextureItem` that binds the program target). Both files are outside
this lane (§5.1), so this design records T0 as the recommendation and does not build it.

### 4.2 Tier (a) — one tile-size picture, N placements

**What it is.** While the dock is open, the engine renders **one** picture of the programme scene at
tile size (`P(tile_w, tile_h)`, e.g. 320×180) once per due frame; the grid draws that picture into
each tile using the geometry's `dest_rect`/`uv`.

**Where the picture comes from.** Not a second compose. The programme canvas is already composed
(P0-6: 1280×720 when a 4K base feeds a 1080p output, 1920×1080 for a 1080p base); the tile picture
is a **scale of that canvas** into a small texture. `PreviewPass` already does exactly this, once
per frame, for the UI preview (`gpu.rs:6485-6488`, area-averaged up to 4×4 taps).

**The reduction must stay inside the pass's kernel.** That shader averages at most 4×4 taps, so it
is honest up to a 4:1 reduction and under-averages beyond it. The tile picture is therefore
`canvas_w / 4` wide at most: **480×270 for a 1920×1080 canvas**, 320×180 for the 1280×720 P0-6
shape (and for the 600×338 dock sheet the panel draws, where the on-screen tile is ~190 px, so the
picture is comfortably oversampled). A 320-wide picture of a 1080p canvas is a 6:1 reduction and
would alias; the alternatives are a 480 picture (cheap, below) or extending the kernel to 6×6 and
measuring it (the P1-8 "footprint must scale with the ratio" lesson,
`crates/ferrous-engine/src/lib.rs:457-472`).

**Cost model.** `(a)` above, at 480×270 (a 1080p canvas, one 4:1 pass):
- engine: 1 pass at 129 600 px = **6.25 %** of the 2 073 600 px program pass; ≥ 0 read-backs if the
  picture can stay a texture, 1 read-back of `P×4` bytes (518 400 B at 480×270) if the shell can
  only take CPU frames. At 320×180 on the 1280×720 shape it is 57 600 px, 6.25 % of that pass and
  230 400 B;
- UI: one draw per tile into the dock canvas (≈1 × `N_dock`), i.e. the same fill the schematic
  already costs minus its 10 % wash;
- VRAM: 0 extra if the picture is a texture in the compositor, `3 × P × 4` = 1.48 MB at 480×270
  (0.66 MB at 320×180) if it is published as a 3-slot ring;
- CPU: the read-back path copies 518 400 B/frame at 30 fps ≈ 15.6 MB/s — trivial, but it is a
  `map` on the render thread, so prefer the texture.

**Why it is not the feature.** Every tile shows the same scene. A grid whose rows say
`Scene A / Scene B / …` while every tile shows the programme is a lie the UI must not tell, and the
panel's own model (`tiles[].scene`) is per-tile. That is why §0 calls (a) plumbing: it proves the
gate, the cadence, the sheet placement and the budget, and (b)/(c) reuse all four.

**Falsifier.** With the dock open on a moving scene and the tier-(a) picture at 320×180:
`compose passes/frame` must **not** move — a tile pass is a pass inside the program's `record`, and
`compose_passes` counts `record` calls, not render passes (`gpu.rs:5948`, `:5992`); +0.5 would mean
a 30 fps side compose and +1.0 a second full compose. `readbacks/frame` must rise by ≤ 0.5 (or stay
at 0 on a texture path), and `compose GPU` by ≤ 0.005 ms. Any larger number is hidden work (§3), not
this pass.

### 4.3 Tier (b) — per-tile source preview, each composed at tile size

**What it is.** Each tile shows the source named for it (a source id, or the scene's first item),
composed alone at tile size. That is today's `watch_source` idea
(`crates/ferrous-engine/src/lib.rs:2433-2446`, compose at `:5728-5800`) widened from one item to N
and given a size.

**What the engine needs.**
1. A **tile source registry**: `Vec<{key, item_id}>` from the config (validated by
   `ferrous-multiview`), with the same bounded validation as the rest of the ABI (≤ 36 tiles).
2. A **compose at a size the compositor does not own**. `compose_nested` composes at the
   compositor's size and the vertical renderer is a second compositor; tier (b) wants "the item's
   layers, transformed to fit a 320×180 box", which is a transform change plus a scissor, not a new
   compositor — the same two additions `DESIGN-PROJECTOR.md` §4.2 lists for the flatten path
   (per-layer transform, per-tile scissor). Reusing them keeps one grid implementation.
3. **Source lifetime**: the dock makes off-air scenes run (their capture/browser/media sources
   start). That is a real product behaviour, not a cost model: today only the egui multiview does
   it, and only while its window is open.

**Cost model.** `k × P(tile_w,tile_h)` per due frame with `k` = distinct tile sources. Nine tiles
at 320×180 is 518 400 px per tile frame — **0.25 of a 1080p program pass** — and at the grid's
30 fps that is 15.6 Mpx/s (7.5 program passes per second). The 36-tile bound is 2.07 Mpx per tile
frame, exactly one 1080p pass, i.e. 62 Mpx/s at 30 fps. So the two bounds that keep tier (b)
affordable are the grid's fps gate and `MAX_TILES = 36`; neither may be relaxed without re-running
this arithmetic.

**Falsifier.** Compose passes/frame must be ≈ `1 + k × (grid_fps / loop_fps)` with the measured
`G_side` per tile-size compose (a 320×180 pass is 6.25 % of the 1280×720 side compose, so
≈ 0.0016 ms each at the measured 0.025 ms). If it is materially above that, the tiles are being
composed at canvas size and cropped — the expensive shape `DESIGN-PROJECTOR.md` §4.2 rejects.

**Measurement that would settle it.** Nothing measures N tile composes today. The closest row is
`render_bench studio` (one 30 fps side compose on the shared compositor, held by a consumer) and
`projector1` in `pwsh -File tools/pipeline-budget.ps1 -Projectors`; when the tile registry exists,
add a `multiview` row to that harness that holds N tile targets and prints `compose passes/frame`,
the sampled side-compose GPU time (the `preview_gpu_ms` sampler already does one target) and
`readbacks/frame`, plus `gpu-probe.ps1 -Launch` for the four states.

**Rejected implementation.** A second `GpuCompositor` at 320×180. It would duplicate the source
texture cache (every capture frame uploaded twice) and each source's filters, and it re-enters the
"one composition feeds all outputs" invariant sideways. The vertical renderer sets the precedent
(own canvas, own layout) but it composes *different* scenes at a *different* aspect; a tile grid
composes the same sources smaller, which the transform path already expresses.

### 4.4 Tier (c) — per-scene tiles (parity with the panel's model)

**What it is.** Each tile shows the scene it names, composed at canvas size and scaled into the
tile — exactly what a `scene:{name}` projector would show. The grid is then a montage of those
pictures.

**What it needs: a scene-target ring set.** Today `CanvasTarget` has three variants and
`ALL`/`COUNT` are 2 for the main renderer (`gpu.rs:37-56`); every `[_; CanvasTarget::SLOTS]` array
and `as_str`/`FromStr` encodes that. A `scene:{name}` target means:
- a **new target kind keyed by name**, not a fourth enum variant: `SLOTS` becomes
  `2 + MAX_SCENE_TARGETS` and the ring arrays grow; `MAX_SCENE_TARGETS` × 3 slots × canvas × 4
  bytes is the VRAM (1080p: 23.7 MB per scene ring, 4K: 94.9 MB — `DESIGN-PROJECTOR.md` §5);
- a **consumer count** so two windows on one scene share a generation (already supported,
  `consumers = N`, `gpu.rs:996-1005`);
- a **compose scheduler**: each scene ring composes only while held, at its own fps gate
  (`preview_target_due`, `lib.rs:4039` — reuse it verbatim);
- **`force_base` discipline**: only the *distinct* scenes a tile names keep their sources running
  and force the base size; the programme tile must ride the existing program ring (T0), not a
  second compose.

**What the projector work already gives us.** The program rack: owner set + consumer count
(`enginebridge.h:389-434`), lease/fence eviction and generation re-open
(`enginepreviewsource.cpp`, `PREVIEW-CADENCE-ATTEMPT.md`), `preview_target_due`'s
"one frame per unheld generation" rule, `MEASURE-PROJECTORS.md`'s rows and gate, and the flatten
rule + per-tile scissor design in `DESIGN-PROJECTOR.md` §4.2. A multiview projector is then
"the sheet at the projector's output size", i.e. one ring at 1920×1080 (23.7 MB) — the same shape
as `projector1`'s row.

**Cost model.** Per due frame: `Σ_distinct_scenes 1` canvas-size composes (+0.5/frame at 30 fps on
a 60 fps loop each) plus the sheet montage (`N_dock` fill at the grid size). VRAM: N × 23.7 MB at
1080p (N = distinct tile scenes, ≤ 36 by config, but ≤ 8 by `MAX_PROJECTORS` for the projector half).

**Falsifier.** `compose passes/frame` must be `1 + 0.5 × distinct_scenes` and `compose GPU` must
stay at `G_prog`; if the *program* pass grows, `force_base` leaked (the `any_shared_wanted` path).
If `readbacks/frame` moves, the grid is being read back on the CPU instead of published as a ring.

**Measurement that would settle it.** This is exactly `projector1`'s measured shape
(`pwsh -File tools/pipeline-budget.ps1 -Projectors`: one distinct-scene ring at canvas size, held,
30 fps → +0.50 compose/frame and 0.022–0.026 ms of side GPU per target, `MEASURE-PROJECTORS.md`
§7), multiplied by the distinct tile scenes. The `projector2`/`projector3` rows already exist to
prove the table shape and will stop reporting `unavailable` when the `scene:{name}` target lands;
the `projector-idle` row is the flat gate that must stay identical to `light`.

---

## 5. Where tier (a) can and cannot land in this tree

### 5.1 The blocker is the shell, and it is precise

Nothing in `ferrous-render` or `ferrous-engine` prevents tier (a). What prevents *shipping* it is
that **QML has no way to draw an engine picture on its own**:

| Path | Why not |
|---|---|
| A `TextureItem` in `MultiviewPanel.qml` bound to `sharedPreview.engineProducer` | Sharing the pane's `EnginePreviewSource` puts two items on one generation; the second lease moves the consumer index under the first (`textureitem.cpp:636-646`). Not safe, and `sharedpreviewcontroller.*` / `enginepreviewsource.*` are another lane's files. |
| A new QML type for a tile picture | Needs `QML_ELEMENT` + registration in `ui-qt/CMakeLists.txt` (forbidden) and a C++ consumer item. |
| An `Image`/`QQuickImageProvider` from CPU RGBA | Needs a new provider registered in `main.cpp`/CMake. None exists for engine frames; the source projector builds a `QSGTexture` from a `QImage` in C++ (`sourceprojectorwindow.cpp:694-706`). |
| `multiviewBridge` handing QML a texture | `ui-qt/multiviewbridge.*` is not in this lane's file set and has no texture surface at all (`multiviewbridge.h:34-73` is config/geometry only). |

So the *smallest* bridge surface that unblocks tier (a) (or T0) is:

```cpp
// multiviewbridge.h — additive: one invokable to drive the gate, and a producer object the item
// binds to. No new QML type is registered; the item below is a C++ class the panel can be handed.
//
// `open` is the dock's effective visibility (open AND on the current tab AND not minimised); the
// engine composes only while it is true. `tile_width` follows the dock canvas so the picture is
// made at the size it is shown at (docs/archive/wip/perf/MULTIVIEW-DESIGN.md 6).
Q_PROPERTY(QObject *tileProducer READ tileProducer NOTIFY tileProducerChanged)
Q_INVOKABLE void setTileTargetActive(bool open, int tileWidth);
```

plus a `MultiviewTextureItem` (the projector lane's `ProjectorTextureItem` with a `"multiview"`
target and **its own consumer count**, not a second `TextureItem` on the program ring) that does
the acquire/bind/release dance. That is ~120 lines of C++ in `multiviewbridge.*` plus the
`projectorwindow.*` pattern, in files this lane does not own. **Until it exists, a QML-only change
would either draw nothing or lie.**

If the engine half lands first (§5.5), the same item can instead sample the tile-sized picture (one
pass, one read-back or one small ring) and the dock draws it per `ferrous.multiview.sheet/1`.

### 5.2 What this lane shipped instead (all of it additive)

1. `crates/ferrous-multiview/src/sheet.rs` (new): the tile-sized picture contract — tile size
   derivation, one draw per tile (`dest_rect` + `uv`, straight from `geometry::compute`), and the
   integer cost the budget needs (compose pixels, copy pixels, read-back bytes, ring VRAM).
2. `ferrous_multiview_sheet_json(config, sheet_w, sheet_h, tile_w)` in
   `crates/ferrous-multiview-ffi` (+ regenerated `include/ferrous_multiview.h`): the document a
   renderer and the shell both consume. It is the contract `DESIGN-PROJECTOR.md` §4.2 demands and
   the number §3 quotes.
3. `crates/ferrous-engine/examples/multiview_tile_bench.rs` (new): the measurement that settles
   tier (a) **without any engine change** — see §5.4. It measures tier (a)'s exact engine shape
   (one 480-wide preview pass at 30 fps + its read-back, on a real 1080p program composition pinned
   at base by the program ring) against the same scene with the pass off.
4. No change to `crates/ferrous-render/src/gpu.rs` or `crates/ferrous-engine/src/lib.rs`. The
   intended patch is §5.5; it is 3 sites and ~70 lines, and it should be written by a lane that can
   compile it (this lane was told not to build).

### 5.3 Acceptance gates for tier (a)

Run on the reference machine (RTX 4070 Ti SUPER, quiet host), dock open on a **moving** scene,
60 s after a 10 s settle, dock closed vs open in the same session:

| Gate | Command | Pass |
|---|---|---|
| Pipeline budget still PASS | `pwsh -File tools/pipeline-budget.ps1` | six scenes unchanged, exit 0 (baseline gate) |
| `render_bench` not worse | `cargo run --release -p ferrous-engine --example render_bench -- 10 gpu light` and `... 10 gpu studio` | `work mean` within run noise (≤ +0.10 ms / ≤ +5 %), `compose GPU` ≤ +0.005 ms, `compose passes/frame` **+0.0** (a tile pass is not a composition; +0.5 is a 30 fps side compose) |
| Compositor fps follows the ring | `FERROUS_PERF_LOG=1` + `QT_ASSUME_STDERR_HAS_CONSOLE=1 ui-qt\build\ferrous_qt.exe --bench --show-panel multiview`, grep `[qml] compositor fps` | paints ≤ ~1.15 × the ring's publish rate (`GPU-BUDGET.md` §5, `PREVIEW-CADENCE-ATTEMPT.md` attempt 3) |
| GPU busy delta | `pwsh -File tools/gpu-probe.ps1 -Launch` (dock open / closed) **or** `nvidia-smi --query-gpu=utilization.gpu --format=csv -l 1` for 60 s each | 3D delta inside the ±2 pp counter noise; Copy/VideoProcessing unchanged; VRAM +0 (texture) or +0.66 MB (tile ring) |
| Closed means closed | same probes with the dock closed, then minimised, then covered | identical to the no-feature build: `compose passes/frame`, `readbacks/frame`, `canvas copies` do not move; `nvidia-smi` delta 0 |
| Falsifier (§4.2) | the new example, `tile` vs `off` | `compose passes/frame` +0.0, `readbacks/frame` +≤0.5, `compose GPU` +≤0.005 ms |

If any *closed*-state row moves, the gate leaked and tier (a) does not ship (that is the same stop
condition as `MEASURE-PROJECTORS.md` §6's idle gate).

### 5.4 The measurement example (this lane's harness)

`crates/ferrous-engine/examples/multiview_tile_bench.rs` (engine half) and
`crates/ferrous-multiview/examples/sheet.rs` (arithmetic half):

```powershell
# the tier-(a) engine cost: a 1080p program composition, held at base by a requested (unheld)
# program ring, with a 480x270 tile-sized pass at 30 fps (`tile`) and without it (`off`)
cargo run --release -p ferrous-engine --example multiview_tile_bench -- 10 gpu off
cargo run --release -p ferrous-engine --example multiview_tile_bench -- 10 gpu tile

# the same at 320x180, the size the sheet contract's example uses for a 1280x720 sheet
$env:FERROUS_MV_TILE_W = "320"; cargo run --release -p ferrous-engine --example multiview_tile_bench -- 10 gpu tile
Remove-Item Env:FERROUS_MV_TILE_W

# the sheet arithmetic the design quotes (9 tiles on a 1280x720 sheet, 320 px tile picture)
cargo run -p ferrous-multiview --example sheet
cargo run -p ferrous-multiview --example sheet -- 600x338 320 9 contain --json
```

`off` and `tile` print the same rows as `render_bench` (`work mean/p95`, per-stage means,
`compose GPU`, `pipe/frame`), so the delta is the tier-(a) cost; the sheet example prints the cost
block without a GPU. A tile pass is **not** a composition, so `compose passes/frame` must not move;
the read-backs rise by `tile_fps / 60` per frame and the `previews` stage carries the map.

Rows to record: work mean/p95, compose passes/frame, read-back total and BGRA, compose GPU mean,
`gpu wait` and `lagged` (the last two are how a read-back path would show itself).

### 5.5 The engine patch tier (a) still wants (not written here)

Append-only, gated on an explicit option that starts `None`, in this order:

1. `gpu.rs` — a second `PreviewPass` instance in `GpuCompositor` (`tile_pass: Option<PreviewPass>`)
   plus a per-slot read-back buffer, mirroring `preview`/`has_preview` (`gpu.rs:6436-6439`,
   `:5713-5753`, `:6324-6333`, `:6240-6259`). Public API:
   `set_multiview_tile(Option<(u32, u32)>)`, `take_multiview_tile()`, and
   `last_multiview_tile_gpu_ms()` (the `side_timing` pattern, `gpu.rs:5982-5991`).
2. `gpu.rs` — in `record`, one block after the preview block (`gpu.rs:5597-5643`) that draws and
   encodes the tile pass when the option is `Some`, and the matching `map` in the submit path
   (`:5713-5749`). Nothing else in `record` changes.
3. `lib.rs` — `set_multiview_tiles(Option<{width, height, fps}>)` on `Shared`, applied next to
   `set_preview_width` (`lib.rs:4632`) and read next to `take_preview` (`:4986`), publishing into a
   new `Mutex<Option<Arc<PreviewFrame>>>` slot with an accessor. The shell asks for `canvas_w / 4`
   at most (§4.2: the pass averages 4×4 taps; a wider reduction needs a wider kernel, measured).
   **It must not join the `force_base` list** (`:4751-4762`) and must not touch `shared.multiview`
   (the thumbnail carousel, §1.2).
4. The cadence is `frame_no.is_multiple_of(fps.div_ceil(max_fps))`, the same expression as
   `target_due` (`:4927-4937`). No timer, no thread.

---

## 6. What the UI must do (the contract, whichever tier ships)

1. **Compose only while the dock is open *and* visible.** The preview pane already carries exactly
   that one boolean and its reason (`paneVisible`, `sharedpreviewcontroller.h:29-32`: "a requested
   ring keeps the program canvas composing; it may only be open while something draws it"); the dock
   layout supplies "open", "current tab", "minimised" and "floating". Pass one boolean to the
   engine; a closed or hidden dock withdraws it in the same event-loop turn.
2. **Idle when covered.** A dock tab that is not the current tab, a minimised window, or a floating
   window that is behind another window publishes nothing. The engine's `target_due` gate does the
   rest (§2).
3. **A static tile may reuse.** Copy the B4 `SideMemo` rule (`gpu.rs:88-109`): the picture's inputs
   (frame identity, transform, filter plan, ring generation) are compared, and an unchanged tile
   keeps its last publication instead of re-composing. Do not invent a timer for "refresh every
   second".
4. **No timer beyond the ring cadence.** The tile item reports liveness like `TextureItem` does and
   the shared 16 ms driver paces the window (`textureitem.h:18-33`); the grid's own rate derives
   from the ring's measured fps (`previewRingCadenceFps`, `textureitem.h:49-52`). A 60 Hz timer on
   a 30 fps ring is the double-present bug `GPU-BUDGET.md` §5 already paid for.
5. **Do not force the base compose.** Never enable a shared target for the grid. A `preview`-style
   target at canvas size is what makes `force_base` true; the tile picture is a scale of the
   program canvas, not a ring at canvas size (Tier (a), §4.2).
6. **Labels, tally, safe areas stay QML.** The engine has no text renderer; the geometry JSON
   already gives `label_rect`, `label_text`, `safe_rect` (`MultiviewPanel.qml:660-742`).
7. **Fallback is honest.** No D3D12 ring, a LUID mismatch, or a CPU compositor ⇒ the schematic
   stays and the chip says why, exactly as the projector cards refuse today
   (`MultiviewPanel.qml:1324-1339`). Never draw a placeholder over a live-looking frame.

---

## 7. The sheet contract (`ferrous.multiview.sheet/1`)

`ferrous_multiview_sheet_json(config, sheet_w, sheet_h, tile_w)` returns, for the tile-sized
picture:

```json
{
  "schema": "ferrous.multiview.sheet/1",
  "tile":  { "width": 320, "height": 180 },
  "sheet": { "width": 1280, "height": 720 },
  "grid":  { "columns": 3, "rows": 3 },
  "tiles": [ { "index": 0, "scene": "Scene 0", "fit": "contain",
               "label_text": "Scene 0",
               "dest_rect": {"x":12,"y":8,"width":412,"height":232},
               "uv": {"u0":0.0,"v0":0.0,"u1":1.0,"v1":1.0} }, ... ],
  "empty_cells": [ ... ],
  "cost": {
    "composePixels": 57600, "copyPixels": 860256, "sheetPixels": 921600,
    "composeFractionOfSheet": 0.0625, "copyFractionOfSheet": 0.933438,
    "readbackBytes": 230400, "readbackRowBytes": 1280, "ringVramBytes": 691200
  },
  "warnings": [ ]
}
```

Rules it enforces (and the tests pin):

- `tile_w` is in 16..=4096 and `tile_h` is **derived** from the sheet aspect and rounded to an even
  number, so the tile picture is a scaled copy of the canvas with no extra letterboxing;
- every `dest_rect`/`uv` is the geometry's, unchanged — a second grid implementation is forbidden
  (`DESIGN-PROJECTOR.md` §4.2);
- `readbackBytes` uses the 256-byte row alignment the GPU copy needs (`gpu.rs:5624-5625`);
- `ringVramBytes` is 3 slots × BGRA8 at the tile size (`shared.rs`, `gpu.rs:996-1018`);
- the document is deterministic: same config and sizes ⇒ same bytes.

At 320×180 on a 1280×720 sheet: **one compose of 57 600 px (6.25 % of a sheet pass)** and the
N scaled copies cost **860 256 px (93.3 % of one sheet)** — at most one sheet's fill, because the
tiles partition the sheet; that partition is the non-overlap guarantee the geometry tests already
prove (`crates/ferrous-multiview-ffi/src/tests.rs`).

---

## 8. Task status

| Item | State | Where |
|---|---|---|
| Sheet contract + cost arithmetic | done, tested | `crates/ferrous-multiview/src/sheet.rs`, `ferrous_multiview_sheet_json` |
| Tier-(a) engine measurement without engine changes | done (example) | `crates/ferrous-engine/examples/multiview_tile_bench.rs` |
| Tier-(a) engine pass (append-only, opt-in) | **not written** — §5.5, needs a compiling lane | — |
| QML live tiles (tier (a) or T0) | **blocked** on the bridge surface §5.1 | `ui-qt/multiviewbridge.*` (not this lane) |
| Tier (b) | **implemented + measured** (engine, render crate, Qt item with T0 fallback) | §10 (`render_bench multiview`) |
| Tier (c) | design only (scene-target ring set) | §4.4, `DESIGN-PROJECTOR.md` §5 |
| Measured before/after table | **tier (b) row measured** — §10.4; the grid/QML cadence rows are owed | §10.4, §10.8 |

---

## 9. T0 status (2026-12-07, `ui/modern-shell`)

This section supersedes the "QML live tiles" row of §8 and the "blocked on the bridge surface"
sentence of §4.1/§5.1. T0 is implemented; it is not built or measured yet (the lane that wrote it
holds no build). Nothing in `crates/` changed.

### 9.1 What shipped

| File | Change |
|---|---|
| `ui-qt/enginebridge.h/.cpp` | `ProgramRingOwner::MultiviewRing = 2`, `kMultiviewConsumers = 1`, `previewSharedEnableMultiview()` / `previewSharedDisableMultiview()`, the consumer arithmetic in §9.2, and `createMultiviewGridItem()` (the one-dock factory, §9.4). |
| `ui-qt/multiviewtextureitem.h/.cpp` (new) | the grid item: one program-ring lease, N quads, a `PreviewLease` gate + watchdog, release-before-abandon. |
| `ui-qt/textureitem.h/.cpp` | one additive export: `signalPreviewFenceFree()` over the existing `PreviewFenceSignaller`. No change to `TextureItem`/`TextureNode` behaviour. |
| `ui-qt/MultiviewPanel.qml` | the canvas is three layers (tile cards → live grid → overlays), the chip reports the item's own state, the schematic stays the fallback. |
| `ui-qt/CMakeLists.txt` | the two new sources in the QML module's `SOURCES`. No `QML_ELEMENT`. |

### 9.2 The owner-bit arithmetic (the part §4.1 under-specified)

The design said "a multiview consumer is a third owner with one painting lease" and left the count
as "the cap becomes the design constraint". That is not sufficient: the pre-existing rule was
`consumers = max(own ask)`, and a **maximum cannot serve three owners**. With the Preview dock open
the ring serves two fences; the grid holds a third lease at the same time, and
`acquire_shared_target` answers `FERROUS_E_AGAIN` to whichever acquire lands third — for ever, not
once. Two more holes sat beside it: the pane's 4 s stall recovery (`previewSharedReRequestFor`)
re-asked for its own two and would reshape a three-fence generation back down to two under the
grid's lease; and a projector's own ask (`desiredConsumers()`) counts "any second owner" as the
Preview pane, so it over-asks now that a third owner exists.

What `previewSharedEnableFor` does now (`ui-qt/enginebridge.cpp`):

- `ringConsumersFor(owner, asked)` keeps the pane's floor at 2 and gives the grid exactly 1
  (`kMultiviewConsumers`). The grid must not inherit the pane's floor: its lease is taken in the
  scene-graph sync and closed by that same frame's `afterFrameEnd`, so a second lease is never
  open beside it.
- Every owner's ask is recorded (`m_programRingAsks`), and the generation is sized to the **sum of
  the asks of the owners on the ring**, never below what the live generation already serves
  (an owner that withdraws does not shrink it under the ones that stay: a reshape on every close
  would rebuild the generation for those windows). The sum is idempotent — reopening the grid asks
  for the same three fences and does not ratchet up — and nothing in the enable path can shrink the
  count, so a join can never revoke another owner's fence.
- `previewSharedReRequestFor` applies the same sum + floor, so a recovery can never lower it
  either (the pane's 4 s stall recovery no longer reshapes a three-fence ring down to two under
  the grid's lease).
- Withdrawing an owner clears its ask and its bit; only withdrawing the last owner disables the
  ring and forgets the shape.

The sequences this produces (fences per generation, `kMaxConsumers = 4`):

| Step | Fences |
|---|---|
| Preview pane first (`ask 2`) | 2 |
| Grid joins (`+1`) | 3 |
| Grid alone (nothing else ever joined) | 1 |
| Grid first, then pane joins (`+2`) | 3 |
| Grid first, then one projector (`ask 1 + pane-floor 2`) | 4 |
| Pane + grid + 2 projectors | 4 (5 concurrent leases: E_AGAIN, §4.1's cap) |

A grid-only ring is three slots × one fence — the 23.7 MB of BGRA8 at 1080p is the ring the
compositor must publish anyway, and a configured consumer that never leases costs the producer
nothing (`SharedSlot::holds`).

**First-owner caveat (the §4.1 falsifier already named it).** A ring request sets
`any_shared_wanted ⇒ force_base`. If the Multiview dock is the *only* owner, opening it starts the
program ring where nothing else did, and the counters move by exactly what a Preview pane opening
moves — not by anything the grid draws. The "identical counters" gate below is therefore measured
with the program ring already owned (Preview dock open, or one program projector), which is the
state T0 is meant to be free in. A closed Preview dock + open Multiview dock is its own row and
must match the Preview pane's first-owner row.

### 9.3 The item's lease/watchdog design

One protocol, no second one: the projectors' per-frame sequence plus the pane's C1/C2 release
discipline.

1. **Acquire** in `MultiviewTextureItem::updatePaintNode` (the sync), rate-gated to
   `previewRingGapMs(previewRingCadenceFps(measured, programRingFps()))` so a present caused by
   another dock's animation cannot take a lease the ring has not published for. One lease at a
   time (`node->leaseHeld()` is the guard, never a second acquire).
2. **Wait** on the consumer's fence with `ID3D11DeviceContext4::Wait(signal_value)` in
   `beforeRendering` (render thread, before Qt records the draws). No keyed mutex anywhere on this
   path, so `AcquireSync` cannot time out here by construction.
3. **Signal + release** from `afterFrameEnd`, after the frame that sampled the texture was
   submitted (`free_value = signal_value + 1`). The lease never spans a frame boundary.
4. **Gate + watchdog** (the C1/C2 lessons): `beginFrame` writes the lease into the item's
   `PreviewLease` (token, generation, fence handle, free value, consumer, adapter LUID,
   `fromAfterFrameEnd = false`). The 16 ms tick claims a lease older than
   `kLeaseSignalDeadlineMs` (2 s) through `claimPreviewLease`, signals the slot free through
   `signalPreviewFenceFree` (the spent signaller now exported from `textureitem.cpp`), then releases
   with `previewSharedReleaseBounded(gen, 0)`, retrying on `FERROUS_E_BUSY`. `fromAfterFrameEnd` is
   false because this lease is sampled by the frame *being* synced, so the pane's paint-count proof
   does not apply; only "no present at all" is actionable, exactly as `TextureItem::onTick` reasons.
5. **Release before abandon**: closing the lease happens before the wrapper is dropped — a window
   change (KDDW float) in `updatePaintNode`, `~MultiviewTextureNode`, and `releaseResources()`.
6. **Failure paths after an acquire** (bad handles, import failure) call `abandonLease`, which
   opens the fence and signals `free_value` before releasing; a LUID mismatch stops acquiring (a
   lease this device cannot sign free is a permanent producer wait) and the schematic stays.
7. **Gating**: active only while there are tiles, the item is effectively visible (closed dock /
   non-current tab / collapsed parent), the window is visible and not minimised or hidden, and the
   engine is `ready`. Withdraw disables the owner bit, cancels the shared preview frame driver and
   logs one `dock closed` line; the tick then stops unless a lease or a deferred release is still
   outstanding. Nothing runs while the dock is closed: no 16 ms timer, no 1 Hz line, no FFI call.

### 9.4 The QML drawing shape

`MultiviewPanel.qml` stacks three layers inside `previewCanvas`:

| z | Layer |
|---|---|
| 0 | tile cards (the `shade` fill; the letterbox bars in `contain`) and the schematic picture (`dest_rect` wash + scene/fit text, hidden while `hasFrame`) |
| 1 | the live grid: one C++ item, one ring texture, one `QSGSimpleTextureNode` child per tile |
| 2 | overlays: tile border, safe guide, label box, PGM/MUTED badges, index |

"A single node with a per-tile scissor/uv update is preferred" does not survive contact with Qt:
`QSGSimpleTextureNode` carries exactly one rect + one normalized source rect per node, and the
geometry's `dest_rect` is *already* the rect clipped to the tile (`cover`) with a matching `uv`
(`geometry.rs: cover()` intersects with the tile), so no scissor is needed at all. N children share
one `QSGTexture` (one `OpenSharedResource1`, one `OpenSharedFence`, one import per generation/slot/
consumer) and one material state, which the batch renderer merges; a hand-rolled 6N-vertex
`QSGGeometry` node would have needed its own material path for no measurable gain. The item scales
`dest_rect` by `item width / sheet width` so a resize between the layout and the bridge's geometry
recompute is a one-frame scale, not a misplaced grid.

The panel feeds the item `multiviewBridge.tiles` and the canvas size. Those rows are
`ferrous_multiview_geometry_json` flattened; their `destX/destY/destWidth/destHeight` + `u0..v1`
are exactly the `dest_rect`/`uv` of `ferrous_multiview_sheet_json` for the same config and sheet
(`sheet.rs` re-projects the geometry and its tests pin the equality). One placement source; no
second grid. The sheet document's own tile-picture size and cost block are not needed by T0, which
samples the canvas, not a tile picture.

Honesty: T0 shows the **programme** in every tile (§0). The header chip says `live program ring`
(or the item's own state text: `waiting for the program ring`, `adapter mismatch`, `device error`,
`program ring unavailable (…)`, `dock hidden`) rather than implying per-scene pictures, and the
per-tile scene names remain the configured labels the geometry carries.

### 9.5 Gates (to be run by the lane that holds the build)

Reference machine, dock open on a **moving** scene, same session, `FERROUS_PERF_LOG=1`,
`QT_ASSUME_STDERR_HAS_CONSOLE=1`.

| Gate | Command | Pass |
|---|---|---|
| Engine counters identical, closed vs open (ring already owned: Preview dock open or one program projector) | `pwsh -File tools/pipeline-budget.ps1`; `cargo run --release -p ferrous-engine --example render_bench -- 10 gpu light`; `... 10 gpu studio` | every row unchanged: `work mean` within run noise, `compose GPU` ≤ +0.005 ms, `compose passes/frame` **+0.0**, `readbacks/frame` +0, `canvas copies` +0 |
| Compositor fps follows the ring | `ui-qt\build\ferrous_qt.exe --bench --show-panel multiview`, grep `[qml] compositor fps`, `[multiview] cadence`, `[engine-preview] program ring` | paints ≤ ~1.15 × the ring's publish rate (`GPU-BUDGET.md` §5), `ring frames` in the cadence line advancing every second |
| Closed means closed | `--bench --hide-panel multiview` (and the default closed layout) | one `[multiview] cadence … dock closed … ring off` line at the transition, then **no** further `[multiview]` lines; the process is idle at 0 % of the previous presents; `nvidia-smi` delta 0 |
| No keyed-mutex / fence stall in a 2-minute open run | same `--bench --show-panel multiview` run, 120 s | no `[texture] consumer AcquireSync` line (the engine path has no keyed mutex), no `[multiview] lease held for … no present`, no `preview ring not advancing` |
| Grid is the ring's first owner (own row) | Preview dock closed, `--show-panel multiview` vs both closed | the delta equals the Preview pane's first-owner delta (the ring publish, not the grid's draws): `compose passes/frame` `1 + fps_ring/loop_fps` at most, `readbacks/frame` +0 |
| GPU busy delta | `pwsh -File tools/gpu-probe.ps1 -Launch` (open / closed) or `nvidia-smi --query-gpu=utilization.gpu --format=csv -l 1` for 60 s each | 3D delta inside the ±2 pp counter noise; no extra VRAM beyond the ring that already existed (T0 allocates nothing) |

Any *closed*-state row that moves fails the gate (§5.3's stop condition).

### 9.6 Where this design was wrong, or is still open

1. **The consumer rule (§4.1).** `max(ask)` cannot express three owners; §9.2 replaces it with
   "add on join, never lower". The design's "the cap becomes the design constraint" was the symptom,
   not the fix.
2. **The bridge surface (§5.1)** is `EngineBridge`, not `multiviewbridge.*`: the panel already holds
   `engineBridge`, and `multiviewbridge.*` is another lane's file. The factory
   (`createMultiviewGridItem`) is a deliberate addition outside the three owner-bit items — QML
   cannot instantiate a `QQuickItem` that has no module registration, and registering a type for one
   dock was the alternative the design itself rejected.
3. **`ferrous_multiview_sheet_json` is not reachable from QML** without touching
   `multiviewbridge.*`, so the panel hands the item the geometry rows (§9.4). When that bridge is
   opened, `sheet_json`'s `tiles[]` can replace them verbatim (same numbers).
4. **`ProjectorOutputController::desiredConsumers()`** reads "more than one owner" as "the Preview
   dock is drawing", so with the grid open beside a projector and the pane closed it asks for two
   fences nobody leases. Harmless (unleased consumers cost nothing) but wrong: the owner set now
   needs per-owner requirements rather than a count. `projectorwindow.cpp` is outside this lane.
5. **"Idle when covered" (§6 item 2)** is not implementable from the shell: Qt does not tell a window
   it is occluded, so a covered-but-not-minimised dock keeps drawing. Closed, non-current tab,
   minimised and hidden are all withdrawn; covered is not, and T0 does not claim it.
6. **`--verify` screenshots change**: the multiview cases now show the program picture in the tiles
   when a ring is being published. The harness's multiview assertions are structural (geometry
   report, control audit, config round-trip) and do not read pixels, but the captured PNGs of cases
   88/89/90 will differ from the 1.1.6 set.

---

## 10. Tier (b) status (2026-12-07, `ui/modern-shell`)

Tier (b) is implemented in the engine and the render crate, wired to the Qt item behind a fallback,
and measured. This section supersedes §4.3's "design only" row in §8.

### 10.1 What it composes, and where

**One sheet, one ring, one lease.** The grid's picture is a single 3-slot BGRA8 ring at
`columns x tile_w` by `rows x tile_h` — 1440x810 for the default 3x3 grid at 480x270 on a 1080p
canvas (13.3 MB). Each tile is drawn into its own **cell** of that ring, and the Qt item samples the
cell with the geometry's `uv` remapped into it (`u = (cell_x + u*tile_w)/sheet_w`), so one texture,
one fence and one lease serve the whole grid — the item T0 already draws, with a per-cell uv.

**No fourth `CanvasTarget`, and no `force_base`.** The sheet is not a canvas target: it has its own
`Option<TileSheet>` on the compositor (`GpuCompositor::enable_multiview_sheet`), its own publication
slot on the engine (`Shared::multiview_sheet`, not the `[_; CanvasTarget::SLOTS]` arrays), and it
never appears in `shared_preview_cfg`. So it cannot set `any_shared_wanted` and cannot put the
programme compose back at the base size (the trap §1.2 records for the thumbnail carousel). The
measured row in §10.4 shows the programme compose width unchanged at 1280x720.

**Per-tile compose, one pass.** A sheet frame is `prepare` (one layer table for every due cell) +
**one** render pass that, for each due cell, sets a scissor to the cell, paints its background and
draws its layers + **one** submit. Nine moving tiles are one pass, not nine; `compose passes/frame`
rises by `sheet_fps / loop_fps` (0.5 at 30 fps), not by the tile count. The tile's item is
`compose_filter_ab`'s shape widened from one item to N: the item it names (an `Item(id)` or a
scene's first item) **alone**, fitted to its cell (`contain`/`cover`/`stretch`) in the sheet's own
pixels. `Renderer::set_sheet_space` makes the P0-6 base->compose scaling a no-op for exactly that
gathering, and `prepare_sheet` builds the layer table against the sheet as its canvas, so nothing in
the path composes at canvas size and crops.

**Rejected, and why.** (a) A second `GpuCompositor` at 480x270: it duplicates the source-texture
cache and every source's filters (§4.3). (b) Per-tile rings (nine rings, nine leases): the item
would need nine leases and nine fences per frame, and the shell caps a generation at 4 consumers.
(c) A canvas-size compose per tile cropped to the tile: the expensive shape §4.3 rejects; the
measured per-tile GPU (§10.4) is 0.0023 ms, which that shape could not be.

### 10.2 The memo key (per tile, per slot)

`SideMemo`'s rule, one step narrower because a **ring rotates three slots**: a cell drawn into slot
0 is *not* in slot 1 until it is drawn there. So the key is

```
(slot, cell index, cell rect, ring generation, caller's per-tile serial, inputs_of(layers))
```

and a tile is redrawn in a slot only when one of those moved. Consequences, which the tests pin:

- the first three publishes of a new grid draw every cell (each slot gets its copy); after that a
  still sheet draws **nothing** and hands the previous publication back (no pass, no submit, no
  fence) while the ring's next slot is free;
- a moving tile redraws **only its own cell**: one pass, one cell, the other eight keep the pixels
  already in that slot;
- the engine's per-tile serial is `request.serial + a generation the engine bumps when the tile
  starts naming a different source`, so a swap redraws even when the layers happen to compare equal
  (the filters pane's finding 4, applied per tile).

### 10.3 The engine surface

```rust
// ferrous-engine (public)
pub enum MultiviewTileSource { Item(u64), Scene(String) }
pub enum MultiviewFit { Contain, Cover, Stretch }          // Contain is the default
pub struct MultiviewTileRequest { index: u32, source: MultiviewTileSource, fit: MultiviewFit, serial: u64 }
pub struct MultiviewGrid {
    tile_width: u32, tile_height: u32,                     // 0 height = derived from the canvas aspect
    columns: u32, rows: u32, max_fps: u32, consumers: u32,
    tiles: Vec<MultiviewTileRequest>,
}
impl MultiviewGrid { pub fn sheet_size(&self, canvas: (u32, u32)) -> Option<(u32, u32)>; }
pub struct MultiviewStatus { active, sheet, requested_tiles, served_tiles, drawn_tiles,
                             composes, gpu_ms, generation, serial, reason }
impl MultiviewStatus { pub fn per_tile_gpu_ms(&self) -> Option<f32>; }

Engine::set_multiview_grid(Option<MultiviewGrid>)   // some = dock open and visible; none = withdraw
Engine::multiview_grid() -> Option<MultiviewGrid>
Engine::multiview_status() -> MultiviewStatus
Engine::shared_multiview_sheet() -> Option<SharedPreview>   // last publication, no lease
Engine::acquire_multiview_sheet() -> Option<SharedPreview>   // pair with release_shared_preview(gen)
```

The render crate adds `Renderer::enable_multiview_sheet/disable_multiview_sheet/
compose_multiview_sheet/...` over `ferrous_render::MultiviewTile { index, cell, serial, layers }`,
`multiview_sheet_held/consumers/vram`, `last_multiview_sheet_gpu_ms`, `multiview_sheet_drawn` and
`set_sheet_space`, and `SharedCanvasRing::next_index/next_is_free` (the memo needs to know which slot
`prepare` will take before it decides what to draw).

**Gating.** The sheet composes only while the request is applied, the rate gate is due and a consumer
holds the ring — with the same first-frame exception as the preview target, so a window can acquire a
ring that has never published. A withdrawn request disables the ring and resets the status in the same
frame. The tile sources join `sync_sources`' wanted set only while the request exists, so a closed
dock starts no source (the grid does start the sources of off-air scenes while it is open: that is the
honest product behaviour §4.3 asks about).

### 10.4 Measured (this machine, RTX 4070 Ti SUPER, 8 s at 60 fps, `--warmup 3`)

The row is new in `render_bench`:

```powershell
cargo run --release -p ferrous-engine --example render_bench -- 10 gpu light
cargo run --release -p ferrous-engine --example render_bench -- 10 gpu multiview
$env:FERROUS_BENCH_MV = "off"; cargo run --release -p ferrous-engine --example render_bench -- 10 gpu multiview; Remove-Item Env:FERROUS_BENCH_MV
```

`multiview` builds nine distinct scenes (one `TestPattern` item each, all animated, so every tile is
a *moving* picture — the falsifier's worst case) and requests a 3x3 grid of 480x270 tiles at 30 fps
with one consumer held for the whole run.

| Row | work mean (ms) | compose passes/frame | read-backs/frame (bgra) | compose GPU (ms) | sheet compose GPU | programme compose width |
|---|---|---|---|---|---|---|
| `light` | 2.39 | 1.00 | 1.000 (0.000) | 0.020 | — | 1280x720 |
| `multiview`, grid open | 3.18 | **1.50** | **1.000 (0.000)** | 0.016 | **0.019 mean, 0.0021 ms/tile** (301 sheets, 9 cells each) | **1280x720** |
| `multiview`, `FERROUS_BENCH_MV=off` | 2.45 | 1.00 | 1.000 (0.000) | 0.020 | — | 1280x720 |

Read against the budget rules:

- **`compose passes` rises by exactly the sheets**: +0.50/frame = one sheet pass per due frame at
  30 fps on a 60 fps loop, for nine tile composes (the pass is batched; the alternative shape is +4.5).
- **`compose GPU` stays at the programme's**: 0.016 vs 0.020 ms (run noise), and the sheet's own pass
  is **0.0021 ms per tile** at 480x270, under the 0.005 ms bar of §4.3 by 2x.
- **`readbacks`/`bgra_readbacks` do not move** (1.000/0.000 in all three rows): the pane is served by
  the ring, not the CPU.
- **The programme compose width does not move** (1280x720, the P0-6 shape): no `force_base` term.
- **Frame pacing does not move**: interval 16.67 ms, sd 0.18–0.21, p99 17.1 in all rows.
- **The honest cost is CPU, not GPU**: `work mean` +0.79 ms and the `previews` stage 0.11 -> 0.79 ms,
  i.e. ~1.6 ms of render-thread CPU per sheet (nine item gathers + one prepare + one submit) spread
  over two 60 fps frames. The same row at **16 tiles** (`FERROUS_BENCH_MV_TILES=16
  FERROUS_BENCH_MV_COLUMNS=4`) gives a 1920x1080 sheet (23.7 MB), **0.039 ms per sheet = 0.0024 ms
  per tile** (still one pass, still 1.50 passes/frame, still 1.000 read-backs, programme still
  1280x720) and `work mean` 5.62 ms: the GPU is flat per tile and the **CPU is linear in tiles**
  (~2.4 ms/sheet at 16). That is why §4.3's `MAX_TILES = 36` and the fps gate stay the bound, and why
  the default grid is nine.

### 10.5 Tests

`cargo test -p ferrous-render --lib shared_preview_tests` (needs a D3D12 adapter; each test skips
itself otherwise) proves the pixels and the counters on a real device, reading the sheet back over a
second D3D11 device:

| Test | What it pins |
|---|---|
| `a_still_tile_set_reuses_every_cell` | the first three publishes draw both cells (one pass each); after that `compose passes` is 0, `drawn_tiles` 0, and the *same* publication serial comes back — a still tile set costs nothing |
| `a_moving_tile_recomposes_only_itself` | one changed tile -> exactly 1 pass, 1 cell drawn, and the still cell's pixels are unchanged in the published slot |
| `different_sources_land_in_their_own_cells` | two sources land in their own cells (checked at four pixels across the cell boundary): the per-cell placement is the cell rect, not the sheet |
| `the_sheet_never_touches_the_program_target` | composing the sheet adds exactly 1 pass, 0 read-backs, and leaves the programme ring's generation/slot/serial untouched; disabling the sheet leaves it untouched too |
| `the_window_multiview_sheet_is_the_published_slot` | on a compositor the window lent its device to, the accessor hands out the published slot with the sheet's two cells in it (read back through the same device), a generation that moves when the ring rotates, and *nothing* once the grid is disabled |
| `the_window_multiview_sheet_needs_the_window_device` | a compositor with a device of its own publishes the same ring but hands the window nothing |

`cargo test -p ferrous-engine --lib window_multiview_sheet_tests` pins the hook's two rules without
a GPU: `multiview_sheet_due` (a displayed sheet keeps publishing with no lease; an undisplayed,
unheld one is idle, and the rate gate and the first-frame exception still hold) and
`window_sheet_slot` (no grid or no window texture is `None`; a published sheet on the window's
device is the `(picture, generation, serial)` the accessor returns).

`cargo test -p ferrous multiview` pins the classic dock's half with no rendering and no engine:
`sheet_cells` for a 2x2, a 2x3 and a 1x1 grid (row-major `dest` and the exact `uv` of each cell,
taken from the applied grid and the reported sheet size), a `None` sheet falling back to the
programme picture, `present_sheet && sheet.is_none()` reporting `waiting` (and still doing so when a
texture is in hand but the engine has not confirmed a composed sheet, or the texture is from another
layout), and a texture-id change being what the cells sample (a repaint) with the cell geometry
unchanged.

`cargo test -p ferrous-engine --lib multiview_grid_tests` pins the arithmetic: the sheet size (480
wide on 1080p -> 1440x810, 3x3), the cell rectangles (`tile_cell` = the Qt item's uv arithmetic), and
that a scene tile resolves to the scene's first item.

### 10.6 The Qt side, and the export it still needs

`MultiviewTextureItem` gained `tileSheet`, `tileColumns`, `tileRows` and the per-cell uv remap in
`syncChildren` (one arithmetic, `index % columns`, `index / columns`, matching `tile_cell`). The panel
sets them from `multiviewBridge`'s config in `syncLiveGrid`, and the chip now says `live tile sheet`
(when a sheet lease is on screen) or `live programme (no tile sheet)` — it never labels the programme
picture as per-scene.

The item reaches the sheet through **named invokables on `EngineBridge`**, looked up with
`QMetaObject::invokeMethod`, so it compiles and runs against today's bridge and degrades to T0:

| Invokable (on `EngineBridge`) | Returns | Meaning |
|---|---|---|
| `multiviewSheetAcquire() -> QVariantMap` | `{code, width, height, format, ringSize, consumerIndex, consumers, slot, generation, textureHandle, fenceHandle, adapterLuid, signalValue, freeValue, serial}` | one lease of the grid's sheet generation (the same fields as `FerrousSharedPreview`); `code` is a `FERROUS_*` value |
| `multiviewSheetEnable() -> QVariantMap` | `{code, reason}` | apply the bridge's current grid request and enable the sheet ring; called only while the dock is visible |
| `multiviewSheetDisable()` | — | withdraw the request (dock closed, tab changed, minimised) |

Those three are the only bridge work left, and behind them the FFI needs the engine exports this lane
could not add (`crates/ferrous-ffi` is another lane's): 

```c
FerrousCode ferrous_multiview_grid_enable(struct FerrousEngine *handle, const char *config_json, uint32_t tile_width, uint32_t max_fps, uint32_t consumers);
FerrousCode ferrous_multiview_grid_disable(struct FerrousEngine *handle);
FerrousCode ferrous_multiview_grid_acquire(struct FerrousEngine *handle, struct FerrousSharedPreview *out);
FerrousCode ferrous_multiview_grid_release(struct FerrousEngine *handle, uint64_t generation);
double ferrous_multiview_grid_gpu_ms(struct FerrousEngine *handle);
uint32_t ferrous_multiview_grid_tiles(struct FerrousEngine *handle, uint32_t *served, uint32_t *drawn);
```

`config_json` is a `ferrous.multiview/1|2` document: the tiles (`index`, `scene`, `fit`) become
`MultiviewTileRequest::Scene` with `MultiviewFit` from `fit`, which keeps `ferrous-multiview` the one
parser of the document (no second grid in the ABI).

### 10.7 The window hook: the classic shell draws the sheet too

Tier (b) reaches the Qt item through the D3D12 ring (§10.6). The **egui** shell cannot sample a
shared ring at all — its window draws with the device it already owns — so it gets the same picture
the preview has always taken: **the published slot itself, on the window's own device**, with no
read-back and no copy to the CPU (`share_window_device`, `PreviewPass`/`window_preview`).

**Engine surface (additive).**

```rust
// ferrous-engine
Engine::window_multiview_sheet() -> Option<WindowPreview>      // the sheet, as a window texture
Engine::window_multiview_sheet_supported() -> bool             // ask before requesting the grid
Engine::set_multiview_sheet_displayed(bool)                    // "the dock is drawing it"
Engine::multiview_sheet_displayed() -> bool

// ferrous-render
Renderer::window_multiview_sheet() -> Option<(wgpu::Texture, u64)>   // (slot texture, generation)
GpuCompositor::window_multiview_sheet() -> Option<(wgpu::Texture, u64)>
```

`WindowPreview` is the preview's own struct, so `app.rs` registers the sheet with the **same**
`register_window_preview` helper it already calls for `window_preview`/`window_vertical_preview`.
Its `texture` is the sheet ring's published slot (BGRA8, the sheet contract's format; the
programme preview's is RGBA8 — egui takes the format from the texture). `generation` moves with the
**slot**: the ring rotates three canvases, so the window re-points its egui texture on the publishes
that land in a different slot (`generation = ring.generation * 4 + slot`, unique per ring and
slot), and a still sheet — which publishes nothing (§10.2) — keeps both the texture it has and the
pixels in it. `serial` is the ring's publication serial for that picture.

**Gating, in three places.**

1. **The compositor**: `window_multiview_sheet()` answers only when the compositor draws on the
   window's device (`on_window`, i.e. `share_window_device` succeeded — *GPU preview*) and the sheet
   has published. With a device of its own it is `None`; the ring still serves D3D12 consumers.
2. **The engine slot**: the render loop fills `shared.window_multiview_sheet` from
   `(grid requested, compositor's slot, publication serial)` — `None` without a request, so a
   withdrawn grid drops the picture in the same frame the ring is retired, and `None` after a
   device rebuild until the new compositor re-enables the sheet.
3. **The shell**: `window_multiview_sheet_supported()` (an atomic, published from the compositor
   probe with the shared-preview support, cleared by a rebuild) answers before the first sheet
   frame, because the dock must know *whether to request the grid at all*. When it is false the
   dock requests nothing and keeps drawing the programme picture in every tile — its existing
   honest `programme` chip. Nothing is allocated, composed or started on that path.

**"Displayed" stands in for a lease.** The preview target composes while a consumer holds its ring
(`preview_target_due`); the sheet's gate is the same rule plus one term:

```rust
fn multiview_sheet_due(ready, held, displayed, published, due) -> bool {
    preview_target_due(ready, held || displayed, published, due)
}
```

The egui window samples the published slot and never acquires the ring, so it holds no lease:
without the `displayed` term an open dock would publish one frame (the first-frame exception) and
then stop. It is the preview's `shared_preview_live` pattern (`set_shared_preview_live`), scoped to
the sheet, and it is ANDed with the capability bit above — a shell that claims to display a sheet
the window cannot sample composes nothing. The flag is **only consulted while a grid request
exists**, so a dock that is closed, hidden or minimised cannot compose however the flag is left;
the dock's own `plan()`/`apply()` already withdraws the request on those paths (§6). The rate gate
and ring reuse are untouched: an unchanged sheet still draws nothing and hands the previous
publication back, so an open dock with nine still tiles costs no pass.

**The dock body is written and inert without `app.rs`.** `app/src/docks.rs` `docks::multiview`
holds the whole dock: the request arithmetic (`MultiviewDock::request/plan/apply/sync`), the pure
painter (`multiview_dock`), and the picture resolver (`tile_picture`) that decides, from the shell's
view and what the engine reports, whether a live sheet, the programme stopgap or the schematic is
drawn. The painter **writes nothing** (`app.rs` calls `sync` and
`Engine::set_multiview_sheet_displayed`), and the cells come from the request the engine applied —
`sheet_cells(grid, status.sheet)` — never from the dock's own config, so the dock cannot sample a
cell the sheet did not compose.

**The app-side diff (the exact hook; `app.rs` is another lane's file).** `register_window_preview`
already exists in `app.rs` (`window_preview`/`window_vertical` are `Option<(u64, egui::TextureId)>`
slots it re-points when the generation changes); the sheet is a third slot of that same registry, not
a second one.

```diff
--- a/app/src/app.rs
+++ b/app/src/app.rs
@@ struct App {
     /// The compositor's preview texture registered with egui: (generation, id).
     window_preview: Option<(u64, egui::TextureId)>,
     /// The same for the vertical canvas.
     window_vertical: Option<(u64, egui::TextureId)>,
+    /// The same for the multiview tile sheet (BGRA8; the dock samples it with a uv per cell).
+    window_multiview: Option<(u64, egui::TextureId)>,
+    /// The live Multiview dock: its tile config and the request it has applied.
+    multiview_dock: docks::multiview::MultiviewDock,
@@ struct App::default()/new()
     window_preview: None,
     window_vertical: None,
+    window_multiview: None,
+    multiview_dock: docks::multiview::MultiviewDock::new(Vec::new()),
@@ fn App::update (where the previews are registered)
         if let Some(rs) = &self.render_state {
             register_window_preview(rs, self.engine.window_preview(), &mut self.window_preview);
             register_window_preview(
                 rs,
                 self.engine.window_vertical_preview(),
                 &mut self.window_vertical,
             );
+            register_window_preview(
+                rs,
+                self.engine.window_multiview_sheet(),
+                &mut self.window_multiview,
+            );
         }
@@ fn App::update (in the dock body, once a `Dock::Multiview` variant exists)
+        // 1. The dock's one write: apply (or withdraw) the grid from the shell's answers.
+        let dock_open = self.multiview_open && !Self::window_hidden(ui.ctx());
+        let canvas = (
+            self.settings.video.base_width,
+            self.settings.video.base_height,
+        );
+        let present_sheet =
+            self.render_state.is_some() && self.engine.window_multiview_sheet_supported();
+        self.multiview_dock
+            .sync(&self.engine, dock_open, present_sheet, canvas);
+        // 2. The shell's statement that its window draws the sheet (never the dock's).
+        self.engine
+            .set_multiview_sheet_displayed(dock_open && present_sheet);
+        // 3. The view: what the shell can present, nothing it has to decide.
+        let view = docks::multiview::MultiviewView {
+            open: dock_open,
+            present_sheet,
+            programme: self.program_texture(),
+            sheet: self.window_multiview.map(|(_, texture)| {
+                docks::multiview::MultiviewSheetTexture {
+                    texture,
+                    // The dock only draws it when this equals what the engine reports as composed
+                    // (`multiview_status().sheet`), so a stale size can never be sampled.
+                    size: self.engine.multiview_status().sheet.unwrap_or((0, 0)),
+                }
+            }),
+        };
+        docks::multiview::multiview_dock(ui, &self.multiview_dock, &self.engine, canvas, view);
```

`canvas` is `settings.video.base_width/height` (`u32`, the same pair `canvas_size()` casts to
`f32`), and `window_hidden` is the `minimised || occluded` check the carousel already uses
(`app.rs` `multiview_visible`). That is the whole wiring: one field pair, one
`register_window_preview` call, one `sync`, one `set_multiview_sheet_displayed`, one view, one paint
call. `register_window_preview` needs no logic change (it re-points on a new generation — the
per-slot move above — and registers the view the first time). `present_sheet` is recomputed every
frame (a device rebuild can flip it); when it is false the dock withdraws the grid and every tile
shows the programme picture. `sync` may run before the `Dock::Multiview` variant exists — it costs
nothing until the dock is drawn (it sends no request unless `dock_open` is true and the dock has
tiles).

**What this costs.** One texture registration on the first sheet frame and a re-point whenever the
ring rotates under the window — no upload, no read-back, no copy, no extra pass. The sheet's own
compose is §10.4's row; the dock adds no GPU work while closed (no request, no source starts).

**Owed.** The `app.rs` diff above and a `Dock::Multiview` variant (the dock body is written and
tested but unwired), then a dogfood run with `FERROUS_PERF_LOG=1` showing the `previews` stage and
`compose passes` matching §10.4's grid-open row and returning to the `light` row after the dock
closes.

### 10.8 Shippable under the GPU-budget rule?


Yes, with the CPU cost stated and the gates below still owed on a packaged shell:

- GPU: +0.5 compose passes/frame for nine moving tiles, 0.0021 ms of compose GPU per tile, 0 added
  read-backs, programme compose width and frame pacing unchanged, and `FERROUS_BENCH_MV=off`
  counter-identical to `light`. `GPU-BUDGET.md` §2's "needs proof" is met by §10.4's table; nothing
  is enabled by config or at startup (the request exists only while the dock is open and visible).
- The one number that is not free is render-thread CPU: ~1.6 ms per sheet at nine tiles (0.79 ms of
  the 60 fps frame mean). That is the price of nine gathers and is bounded by the 30 fps gate and
  `MAX_TILES`.
- Owed: `ui-qt\build\ferrous_qt.exe --bench --show-panel multiview` with `[qml] compositor fps`
  <= 1.15 x the ring's publish rate (the item is unchanged in cadence — it still paints at the ring's
  measured fps and takes one lease per painted frame), `nvidia-smi`/`gpu-probe.ps1` 3D delta inside
  the +-2 pp noise, and the closed-state row (no `[multiview]` lines after the withdraw). The engine
  half of all three is §10.4's `off` row; the window half needs the bridge invokables above.


