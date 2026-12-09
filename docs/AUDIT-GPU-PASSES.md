# GPU pass inventory — everything the 3D engine draws

**Status: evidence only. No behaviour changed by this audit.**
Measurements: `render_bench` dev profile, 6–8 s per row after 2–3 s warm-up, sequential, RTX 4070 Ti
SUPER (Dx12). The machine was contended by Edge/WebView2 and `EncoderServer` during the runs; every
row still held a stable 16.67 ms frame interval. GPU numbers are therefore **contended**, and the
`compose GPU` column is the compositor's own timestamp, not the whole-process GPU utilisation.
`gpu busy` is the engine's `gpu busy ms/s` from `FERROUS_PERF_LOG=1`.

Instruments used: `PipelineCounters` (`crates/ferrous-render/src/gpu.rs:230-400`), the
`pipe/frame` line, `compose GPU`, `preview compose GPU`/`sheet compose GPU`, and `FERROUS_PERF_LOG`.
No new counter was added: the existing inventory distinguishes submissions, draws, copies, NV12
passes, readbacks, filter passes, encoder copies and VRAM separately, which is exactly the set this
audit needs.

## 1. Pass inventory

`ms/s` = measured per-frame GPU time × the rate the pass actually runs at (60 for program, 30 for
side previews/sheets/projectors). “draws” is the `layer draws`/cell count in `pipe/frame`.

| Pass | When it runs | Size | Draws / frame | GPU ms/s | Required by | Verdict |
|---|---|---|---:|---:|---:|---|
| Program compose | A consumer needs the main picture and the static/damage gate does not skip | preview 1280×720 (`light`), 1920×1080 with an output, 1920 with E2's fix | 1 pass, 3 layers (`light`) | **1.2** (`light`, 0.02 ms × 60) | preview, output, Link, studio/multiview | necessary |
| Static prefix (B4) | Same layer set, changed area small | canvas | prefix hit 1.00; 9.59 layer draws (prefix + moving box) | **0.6** (`static`, 0.01 × 60) | program compose | necessary |
| Damage tiles | Prefix hit and the moving box overlaps tiles | 37.8 tiles, 4.11 % of 920 tiles | no extra pass; redraws only damaged tiles | included above | program compose | necessary |
| Ring publication | Program shared target is due and held | 1920×1080 (`ring`), 4K if base | 0.5 canvas copy/frame; 0.5 composition/frame | **0.6** compose (`ring`, 30 fps) | shell Preview dock | conditional |
| Cursor overlay | DXGI pointer report/position changed | sprite over the layer | 1 sprite draw inside the compose (no separate pass) | not separately sampled | the user's cursor | necessary when enabled |
| Scratch / BGRA readback | A CPU consumer (FFmpeg, CPU transition, CPU preview) needs pixels | 1920×1080 normally, canvas size when forced | `4k` 2 readbacks (1 BGRA), `light` 1 (0 BGRA) | included in total row; not in compose GPU | FFmpeg output / CPU mix | conditional |
| Filter chain | A layer has enabled filters | layer size; fused into the compose | **1 filter pass/frame** (`filters`), 364 bind groups over 6 s ≈ 1/frame | **0.6** (`filters`, 0.01 × 60) | filtered source | necessary |
| Filter A/B target | FILTERS-AB pane is open and holding the preview target | one item, preview size, 30 fps | 1 side compose per published slot | ~**0.6** (studio/projector side proxy) | filter pane | conditional |
| Transition (CPU mix) | Program scene transition is playing | canvas | **3 composes** (from, to, mix) in `luma` | ~**1.8** (3 × 0.01 × 60) | transition design | conditional |
| Transition mask | Luma wipe | canvas | mask upload once per transition, not per frame (`mask_uploads` 0 in steady rows) | 0 in steady state | luma wipe | necessary |
| NV12 encode pass | In-process encoder or NV12 Link consumer is active | 1920×1080; 3840×2160 only when the canvas is 4K | 2 passes (luma + chroma) per conversion | in `heavy` total; compose total 0.02 | NVENC / Link JPEG | necessary |
| Source NV12 conversion | A source delivers NV12 instead of BGRA | source size | 0 in these rows (`source nv12 0.00`); one per NV12 source when used | not sampled here | hardware media/capture sources | conditional |
| Main preview | Preview pane visible | 1280×720 when it is the widest consumer | 1 composition | **1.2** | preview dock | conditional |
| Vertical preview / canvas | Vertical output or Vertical dock is on | 1080×1920 | 1 extra compose (`heavy`: 2 total passes) | GPU-BUDGET measured **0.76 ms/frame at 30 fps** for the vertical compose when it is the only consumer | vertical output/dock | conditional |
| Studio preview | Studio mode on with a preview scene | preview size, 30 fps | +0.5 composition/frame (`studio` 1.5 passes) | ~**0.6** side compose | studio pane | conditional |
| Multiview sheet | Grid dock is open and held | 1440×810 sheet, 9 cells of 480×270 | 1.5 program passes; 9 cells in one sheet pass | **0.6** sheet (0.020 ms × 30); 0.0023 ms/tile | multiview dock | conditional |
| Source projector | A projector window holds its target | canvas, 30 fps | +0.5 composition/frame (`projector1` 1.5 passes) | **0.75** (0.025 ms × 30) | projector window | conditional |
| Nested scene | A scene item contains another scene | inner compose size | no extra GPU pass: CPU `compose_transparent` | measured in the layer draw/compose | nested-scene feature | necessary (CPU by design) |
| Scene group | Grouped items | canvas | no extra pass; group transform applied to existing layers | 0 | grouping UI | necessary |
| Encoder canvas→slot copy | In-process encoder is fed | output size (1080p) after E2; 4K only if the canvas is forced | 1 copy/frame | ~**3.2** GPU busy difference pre-fix vs 1080 (`encode4k` 22.4 vs `encode` 19.2 ms/s); now 7.9 MB/frame | NVENC | necessary |
| Encoder VideoProcessorBlt | In-process encoder converts BGRA→NV12 | output size | 1 blit/frame | included in the encoder path | NVENC | necessary |
| Link GPU ring | GPU capture/JPEG Link path is active | Link picture size | one GPU copy into the ring per picture; no CPU read-back | measured in Link runs, not render_bench | Link receiver/sender | necessary |

Key rows: `light` 1.2 ms/s compose; `static` 0.6; `filters` 0.6; `studio` 1.2 (1.5 passes);
`multiview` 0.6 sheet; `projector1` 0.75 side; `ring` 0.6 at 30 fps with 151 composes skipped and 152
publications over 6 s; `luma` 1.8 across 3 passes; `4k` 4.2 at 1080p compose; `encode4kheavy`
4.2 at 1080p compose, 7.9 MB slot copy.

## 2. Ranked findings

Only findings with a measured or derivable GPU cost are ranked. Sizes and byte rates are from the
rows above; a “save” is the work that disappears only if the named consumer is actually absent.

1. **E2: a 4K canvas behind a 1080p encoder (landed, and now measured cleanly).**
   `force_base` used to include encoded outputs (`src/lib.rs:7528` before the fix). With
   `encode4kheavy` the old shape composed **3840×2160** (prefix 0.00): **6.85 ms/s** compose,
   **31.6 MB/frame** slot copy, **174 MB** VRAM. The fixed tree composes **1920×1080**: 4.39 ms/s,
   7.9 MB/frame, 80 MB. Saving: **~2.5 ms/s compose, 23.7 MB/frame, 94 MB VRAM**. Risk: the canvas
   resize at output start (R7 handles it in place); already accepted.
2. **Vertical canvas when nothing displays it.** A second 1080×1920 compose at 30 fps is
   **0.76 ms/frame = ~22.8 ms/s** when it is the only consumer (`GPU-BUDGET.md` measured).
   `heavy` composes twice per frame. It is necessary when a vertical output/dock exists; the only
   waste is a vertical configuration left enabled with no vertical consumer. Trigger: vertical
   canvas on; file: engine `src/lib.rs:8082` onward and the vertical preview gate at `:8267`.
3. **Studio/projector side preview.** +0.5 composition/frame at 30 fps, **~0.6–0.75 ms/s**. It runs
   only while the pane/projector holds the ring (`studio` 1.5 passes; `projector1` 1.5). The unheld
   row is the proof it should not run: `projector-idle` is counter-identical to `light` (1.00 pass,
   1280×720, no side compose). Risk of removing: pane/projector freezes. Keep the hold gate.
4. **Program-ring publication copy.** 0.5 full-canvas copies/frame at 30 fps (`ring`), ~8.3 MB per
   1080 copy = **~250 MB/s**; 4K would be ~0.95 GB/s. The copy exists because the Qt consumer is on
   another device. A view is only legal if the consumer is on the same device; that is a platform
   question, not a free change. File: `crates/ferrous-render/src/lib.rs:939` (shared-live early
   path) and engine publication at `src/lib.rs:8076`. Risk: cross-device sharing breaks.
5. **Transition CPU mix.** Three canvas-sized compositions (from, to, mix) plus a BGRA read-back
   (`luma`: 3 passes, 1.00 BGRA readback, 26 MB canvas, 6.71 ms work). GPU compose is only
   ~1.8 ms/s; the cost is the read-back/CPU mix. The on-GPU variant exists but is unapproved
   (`GPU-BUDGET.md` P1-7: 3 vs 2 passes, fewer readbacks). Trigger: scene transition; file
   `crates/ferrous-render/src/gpu.rs:3243-3526`, engine `src/lib.rs:7823`.

## 3. Scenes that draw more than the picture needs

- **Preview with the dock closed:** the engine already gates on the request; `ring` with one held
  consumer at 30 fps skipped **151 of 301** compositions and published 152 frames. No extra compose
  when the pane is closed. 
- **Studio/projector with no consumer:** `projector-idle` is identical to `light` — no side compose,
  0 MB ring VRAM, one program compose at 1280×720. No waste.
- **Multiview with the dock closed:** `FERROUS_BENCH_MV=off` returns every number to `light`; the
  grid's 1.5 passes and 9 cells exist only while the sheet is held.
- **Filters:** the three-filter scene reports **one filter pass/frame**, not three; the chain is
  fused. The moving box is the only filtered layer in that row, so the pass is not per group.
- **Two canvases:** `heavy`'s second canvas is the configured vertical one; when it is not
  configured, no second compose appears. It is not a hidden always-on canvas.
- **A copy that could be a view:** only the program-ring publication is a candidate, and only on a
  same-device consumer. The 4K→1080 encoder slot copy is also a copy, but it is the encoder's input
  and the E2 fix already reduces its size.
- **Clear/load:** the transition scratch pictures are cleared/loaded per transition frame; the
  steady-state rows show `mask uploads 0`, so the mask is not re-uploaded. No per-frame clear was
  observed outside a transition.
- **4K spare after E2:** `encode4kheavy` now shows **80 MB** with a **33 MB spare** while composing
  at 1080. That looks like dead VRAM, but it is the retained 4K surface used for the in-place R7
  resize; releasing it would make the next output-start resize allocate again. No action measured.

## 4. Measured, no action (“looks bad, is fine”)

1. **Static prefix + damage tiles.** `static` is 0.6 ms/s compose and 37.8/920 tiles (4.11 %), not a
   full 1280×720 compose every frame. The prefix hit rate is 1.00 and the cache is 4 MB.
2. **Nine multiview tiles.** 0.020 ms/sheet at 30 fps = 0.6 ms/s, 0.0023 ms/tile. Nine distinct
   scenes are cheaper than one full program compose on this GPU.
3. **Studio/preview side compose.** ~0.6 ms/s at 30 fps; the `studio` row's 1.5 passes are the gate
   working, not a duplicate program compose.
4. **Filter bind groups.** 364 bind groups over 362 frames ≈ **1/frame**, not 364/frame; the fused
   chain keeps one bind per moving source. `filter resources 0 buffers / 0 writes`.
5. **Encoder slot copy.** 7.9 MB/frame at 1080 is one copy/frame; it is the encoder's input, not a
   redundant canvas copy. Pre-E2 31.6 MB was a real 4K penalty, now gone.
6. **Ring publication.** 0.5 copies/frame, not one per program frame: the 30 fps gate applies to
   publication and composition. The cost is the cross-device copy, not a wasted compose.
7. **Luma transition.** Three passes look expensive but only run during a transition; the steady
   `light` row has one pass and no mask upload.

**Count: 7 “looks bad, is fine” items.**

### What the bench still cannot express

The 4K-vs-1080 encoder counterfactual cannot be forced on the current tree with
`FERROUS_COMPOSE_BASE=1` once the in-process encoder is attached: `set_canvas_size` refuses
(“the compositor has an in-process encoder attached”), so the fixed row necessarily composes at the
output size. A true single-build A/B needs the encoder to attach after the first base-size compose,
or a startup compose-size switch that is applied before the encoder ring exists. The pre-fix
`encode4kheavy` row provides the 4K counterfactual (`compose 3840×2160`, prefix 0.00); it is
documented above rather than invented.

## 5. Vertical demand (verified: the gate is worth ~0.9 ms/frame)

**Status: verified 2026-12-09 with an isolated A/B.** `render_bench 6 gpu heavy` — the `heavy` scene
configures a 1080x1920 vertical canvas — run twice, the second with
`FERROUS_BENCH_VERTICAL_PREVIEW=0` so the canvas stays configured and loses its only consumer:

| | vertical has a consumer | configured, no consumer |
|---|---:|---:|
| `vertical canvas` pass | **0.87-0.99 ms/frame** | **0.00** |
| `compose passes` | 2.00 | **1.00** |
| `layer draws` | 51.00 | **3.00** |
| `work mean` | 2.57 ms | **1.49 ms** |
| frame `sd` / frames >25 ms | 1.71 / 1 | **0.19 / 0** |
| VRAM (the engine's own gauge) | **43 MB** | **24 MB** |

At 60 fps the gate is worth **~52-59 ms/s of GPU**, **19 MB of VRAM**, one compose pass, 48 layer
draws and **~1.1 ms/frame of CPU**. The earlier 22.8 ms/s in `AUDIT-SUMMARY` #15 came from
0.76 ms/frame at 30 fps; this scene runs at 60.

Reproduce: `FERROUS_PERF_LOG=1 render_bench 6 gpu heavy`, then the same with
`FERROUS_BENCH_VERTICAL_PREVIEW=0`, and read `vertical canvas` and `vram` from the perf line.

### Consumers (the definition written into the code)

`vertical_demanded(output, preview, ring)` (`crates/ferrous-engine/src/lib.rs:315`) returns true
only for:

- a vertical output: record/stream/replay in `OutputMode::Vertical`, the vertical companion file, a
  vertical extra output, or a vertical primary (`v_outputs`);
- a vertical preview dock on screen (`PreviewConfig.enabled && PreviewConfig.vertical`);
- a shared ring request for `CanvasTarget::Vertical` (`v_shared_wanted`).

A configured vertical canvas by itself, a scene transition with no vertical consumer, studio mode, a
projector, and a Link target do **not** demand it. Scene groups/nested scenes only draw inside a
demanded canvas.

### Changes made (unverified)

| file | change | why |
|---|---|---|
| `crates/ferrous-engine/src/lib.rs:315` | new `vertical_demanded` helper + unit test `a_configured_vertical_canvas_alone_is_not_a_consumer` | makes the consumer list explicit and testable |
| `crates/ferrous-engine/src/lib.rs:8210` | `v_needed = vertical_demanded(v_outputs, pcfg.enabled && pcfg.vertical, v_shared_wanted)`; removed the unconditional `in_transition` term | a transition alone must not compose a vertical canvas nobody displays |
| `crates/ferrous-engine/src/lib.rs:350` | `PreviewConfig::default().vertical = false` | the engine's default must not invent a vertical dock consumer; the shell sets it from `preview_px`/visibility |
| `crates/ferrous-engine/examples/render_bench.rs:1033` | `FERROUS_BENCH_VERTICAL_PREVIEW=0` sets `vertical: false` while leaving the canvas configured | the A/B row for “configured, no consumer” |

### Measurements with the existing (pre-change) binary

These were taken before the stop order, using the already-built dev `render_bench`; the new rows
are not in that binary.

| `heavy` (1080p program + 1080×1920 vertical configured + Link) | compose passes | layer draws | work mean | VRAM |
|---|---:|---:|---:|---:|
| vertical preview on (consumer) | **2.00** | 51.0 | 5.89 ms | **43 MB** (canvas 21) |
| `FERROUS_BENCH_IDLE=1` (no preview at all) | **1.00** | 3.0 | 2.50 ms | **21 MB** (canvas 8) |

The vertical compose disappears with the preview off: **one fewer full compose per frame**,
3.4 ms/frame less work, 22 MB less VRAM. This run also disabled the main preview, so it proves the
input path but not the vertical-only isolation; the `FERROUS_BENCH_VERTICAL_PREVIEW=0` row is the
missing isolated A/B until it is built. The audit's 0.76 ms/frame at 30 fps (≈22.8 ms/s) is the
vertical compose measured in `GPU-BUDGET.md` when the vertical canvas is animated and consumed.

**Drop vs keep:** the current code **keeps the vertical renderer idle** and releases its canvas
(`set_canvas_usage(false, false)`), rather than dropping the renderer. Measured idle state: 21 MB
total VRAM instead of 43 MB, no vertical compose, and no re-pay of the ~3.4 ms pipeline cost on the
next request. Dropping the renderer would save the remaining device/pipeline VRAM but re-pay that
startup cost; not measured here, and not needed for the GPU-time win.

### Unverified tests that must run before this is trusted

- helper test above (no-consumer / output / preview / ring);
- a dock-open and a vertical-output-start resume on the next frame;
- `OutputMode::Vertical` stays alive; switching back to Landscape with the dock closed stops it;
- the existing vertical tests (`cargo test -p ferrous-engine --lib vertical`) and `ferrous-render`
  tests. None have been run since the stop order.

## 6. Cursor overlay: still vs moving

**Verdict: a still cursor does not keep the static gate off. A still desktop with a visible, unmoving
cursor idles; only a cursor that actually moves forces a compose.** No code change was warranted or
made.

### Per-frame path

1. **Capture.** `CursorSource::poll` runs once per capture tick (including pointer-only DXGI ticks),
   calls `GetCursorInfo`, and returns `CursorOverlay { position, origin, image }`
   (`crates/ferrous-capture/src/cursor.rs:290-333`). The image is an `Arc<CursorImage>` rebuilt only
   when the cursor *shape* (handle or displayed pixel size) changes (`:307-327`); a moving pointer
   with the same shape reuses it.
2. **Source surface.** `Source::cursor_overlay()` defaults to `None`; DXGI overrides it
   (`crates/ferrous-capture/src/dxgi.rs:1546-1548`). WGC does not: it bakes the OS pointer into the
   captured surface and returns `None` (`crates/ferrous-capture/src/lib.rs:160-163`).
3. **Build the sprite.** `scene_layers` calls `cursor_sprite` for each layer after its frame
   (`crates/ferrous-engine/src/lib.rs:10374`). `cursor_sprite` reuses the cached `VideoFrame` when the
   image `Arc` is pointer-equal (`:10410-10422`), so a still/moving same-shape cursor does **not**
   upload a new texture. It builds a `Sprite` (a small quad transform over the layer) for this
   composition.
4. **Compose.** `SceneLayers::sprites()` flattens them, and `compose_timed_sprites` is called
   (`crates/ferrous-engine/src/lib.rs:10201-10202`). In `ferrous-render/src/lib.rs:916-966`, the
   memo hit is allowed only when `sprites.is_empty()` and not forced/shared-live. **Any visible cursor
   disables the layer-set memo for a composition that happens** — the sprite moves independently of
   the layer buffers.

### Static-skip interaction

The static gate calls `sources_new_picture` (`crates/ferrous-engine/src/lib.rs:10968-10986`), which
compares each source's cursor key — position, origin and image pointer — against the last one
(`:10971-10983`; `cursor_key` at `:10990`). With a still cursor the key is identical, so it does not
set `changed`. It therefore does **not** keep `static_candidate` false. A still desktop with a
visible cursor still reaches `static_scene` once the first picture exists; the overlay is not built
because no composition runs. This is the intended behaviour.

A **moving** cursor changes the key every time it moves, so `static_candidate` is false and a full
compose runs. With a sprite present the memo is bypassed, so it is a full layer compose, not just a
sprite draw. That is the real cursor cost.

### Measured cost

There is **no prebuilt `render_bench` row with a cursor overlay**: every source it constructs
(`Color`, `Text`, `TestPattern`, FFMpeg/encoder outputs) returns `cursor_overlay() = None`; only a
real DXGI source produces one, and the bench cannot inject a synthetic `Source` through
`SourceConfig`. So the still-vs-moving cursor A/B is **not measured**; a bench-only fake cursor
source (or a DXGI row on a controlled display) plus a build would be needed. The numbers below are
the closest prebuilt evidence and the cost model, not a cursor run:

| row / state | compose | compose GPU | work mean | note |
|---|---:|---:|---:|---|
| `static` (still scene + moving box, no cursor) | 1.00 pass, prefix 1.00, damage 4.11% | 0.01 ms/frame = **0.6 ms/s** | 1.24 ms | the still-skip path; a still cursor adds no compose |
| `light` (moving full canvas, no cursor) | 1.00 pass | 0.02 ms/frame = **1.2 ms/s** | 2.89 ms | moving content, similar to a moving cursor forcing a full compose at 1280×720 |
| `4k` at 1080 compose (no cursor) | 1.00 pass | 0.07 ms/frame = **4.2 ms/s** | 7.17 ms | upper end for a full 1080p compose at 60 fps |

Estimated cost of a **moving** cursor on an otherwise still 1080p scene: one full compose per frame
(0.07 ms GPU/frame at 1080p, ~4.2 ms/s) plus the CPU work of the scene, because the sprite disables
the memo. A **still** cursor adds zero; a shape change costs one small cursor texture upload, not a
per-frame upload.

### Cursor over a game

The app does not know whether the captured application draws its own pointer. WGC bakes the OS
pointer into the captured surface and returns no overlay, so there is nothing extra to draw. DXGI
desktop duplication excludes the OS pointer; the engine draws the OS pointer as a sprite when
`capture_cursor` is enabled. If the captured game also draws a software pointer into its frame, DXGI
can show both; avoiding that is a source-setting/product decision (`capture_cursor`), not something
the engine can infer. No change made.

### Fix

None is warranted for the still-cursor case. The remaining optimisation is a **cursor-only redraw**
over the last canvas when the only change is the sprite (avoid the full layer compose); that needs a
sprite-only compose/copy path in `ferrous-render`, which another lane owns and which is not trivial.
The alternative — caching the composed canvas and drawing the cursor into a ring slot — is a new
pass, so `GPU-BUDGET.md` would require a measured product decision. Not attempted.

## 7. Engine split: which passes could leave the 3D engine

The inventory above is a single-engine view: every pass it lists is a `wgpu`/D3D12 render pass, and
`wgpu` records all of them (and its copies) on one **DIRECT** queue, so Windows counts them all as
`engtype_3D`. The one part of the tree already off that engine is the D3D11 **video processor** in
`ferrous-nvenc`. Whether the rest — starting with the **NV12 pass** that feeds FFmpeg outputs and the
JPEG Link — could move there is answered in [`PERF-3D-ENGINE.md`](PERF-3D-ENGINE.md): the two NV12
render passes are **0.0023 ms/frame at 1080p (0.14 ms/s)**, while the read-back they feed
(3.11 MB/frame of plane copy plus a CPU memcpy, because the consumer is a byte buffer) survives any
engine change — so the move is a **no-go**; the per-pass table, the ranked candidates (NV12 encode,
source-NV12 ingest, preview scale) and the blockers are there.


