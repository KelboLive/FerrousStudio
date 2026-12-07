# Multiview: the live grid, measured and decided

**Status:** design of record for the live grid (P1-6), with the tier-(a) plumbing that could be
shipped today. Every number below is either taken from a named measurement in this tree or is
integer arithmetic reproduced by `ferrous_multiview_sheet_json` (see §7).
**Base:** `ui/modern-shell`, 2026-12-07.
**Read with:** [`../../BEYOND-OBS.md`](../../BEYOND-OBS.md) B3/B4, [`../../GPU-BUDGET.md`](../../GPU-BUDGET.md)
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
| Projectors are real, but only on the program ring; `scene`/`multiview` targets are refused with the engine's reason | `ui-qt/MultiviewPanel.qml:1324-1339`, `docs/wip/ui-parity/PROJECTOR-OUTPUT.md` §1 |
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
| `G_side` | **0.022–0.026 ms** a 1280×720 distinct-scene side compose (studio/projector target), **0.0246 ms** at a 1920×1080 preview | `MEASURE-PROJECTORS.md` §7 (`preview GPU` column), `docs/wip/perf/RESULTS-PERF-BATCH.md` (studio row) |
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
// made at the size it is shown at (docs/wip/perf/MULTIVIEW-DESIGN.md 6).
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
| Tier (b) | design only (transform + scissor path) | §4.3, `DESIGN-PROJECTOR.md` §4.2 |
| Tier (c) | design only (scene-target ring set) | §4.4, `DESIGN-PROJECTOR.md` §5 |
| Measured before/after table | **owed** — §5.3 commands | — |
