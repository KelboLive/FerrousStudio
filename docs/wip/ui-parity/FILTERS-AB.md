# FILTERS-AB — a before/after preview on the selected source

**Status:** decision-ready design + measurement plan. **No code changed, nothing built, nothing run**
(the tree is mid-fix and the single-instance lock is held by the owner).
**Base:** `ui/modern-shell`, working tree as it stands 2026-12-07 (includes the C1/C2 preview-cadence
landing and the U14 preview-mask removal).
**Read with:** `docs/GPU-BUDGET.md` §1–§3, `docs/PIPELINE-REBUILD-BRIEF.md` §6/§7,
`docs/BEYOND-OBS.md` B5, `docs/wip/perf/AUDIT-PREVIEW.md` (C1/C2/C4/C7 — the pane rules this reuses),
`docs/MEASURE-PROJECTORS.md` (the flat-gate shape this copies).

**The one-line decision:** ship **route A** — the selected item, alone, through the *existing*
`preview` shared-preview target and its `SideMemo`, driven by **one toggle** in the expanded filter
row, requested only while the pane is on screen. Route B (a dedicated tile-sized target) is the
fallback if the measured 4K ring/fill line fails; route C (a CPU still) is legal only when no ring
can serve the pane, because it adds the one read-back the gates forbid.

Everything below marked **measured** is quoted from `docs/`; everything marked **expected** is
arithmetic with the scenario attached.

---

## 1. What exists

### 1.1 The chain model

| Piece | Where | Note |
|---|---|---|
| The chain a user edits | `crates/ferrous-core/src/filters.rs:121` (`VideoFilter`), `:211` (`Filter<T>`), `:227` (`VideoFilters = Vec<Filter<VideoFilter>>`) | One chain per **scene item**, video and audio separately (`ItemPatch.video_filters`, `crates/ferrous-ffi/src/scenes.rs:57-62, 701-707`). |
| Implemented video kinds | `crates/ferrous-filters-ffi/src/table.rs:213-309` | `chroma_key`, `color_correction`, `scroll`, `lut`, `background_removal`, `plugin`; `PLANNED` is empty (`:211`), so the menu and the engine cannot disagree. |
| Schema / chain ops / presets | `crates/ferrous-filters-ffi/src/lib.rs` (`schema_json`, `add/remove/move/set_enabled/patch`, `describe`, presets) | Pure data + file I/O. **No GPU, no engine.** Nothing here can show a picture. |
| Qt data layer | `ui-qt/filtersbridge.h:46` / `.cpp`, installed at `ui-qt/main.cpp:983` as the `filtersBridge` context property | Holds the **staged** chain locally; writes both chains in one `ferrous_source_update_json` on Apply (`filtersbridge.h:35-38`). This staged/applied split is the crux of §4.3. |
| The surfaces | docks: `ui-qt/FiltersPanel.qml` (dock `filters`, `Main.qml:2035-2045`); dialog: `ui-qt/FiltersDialog.qml` (`Main.qml:2561-2585`) | UI-REFRESH §12.2: the **dialog is the user path**; the dock is a closed tab. Both already render an A/B block. |

### 1.2 Where the GPU plan is built

| Piece | Where | Note |
|---|---|---|
| chain → GPU steps | `crates/ferrous-render/src/filters.rs:490` `VideoFilterChain::plan` | Returns `None` when the chain holds a `Plugin` (`:495-500`): the CPU path only. Drops identity steps at `:589`. A failed LUT is *omitted* and reported as an error (`:566-583`); a background-removal step is omitted until the model has a mask (`:516-531`). |
| step kinds | `filters.rs:255-281` (`GpuFilter::{ChromaKey, ColorCorrection, Scroll, Lut, Matte}`), identity rules `:344-375`, equality `:283-342` | `Scroll` is wall-clock (`plan` `:560`: `self.start.elapsed()`), so its plan changes every frame. `Lut` equality is `Arc::ptr_eq`, `Matte` equality is `mask.version`. |
| plan attached to a layer | `crates/ferrous-engine/src/lib.rs:6797-6913` (`scene_layers`), `:6869-6901` (per-item `gpu_resident_ok` + `c.plan(...)`) | `CachedSource.filters` is one `VideoFilterChain` **per item** (matte worker + one-entry LUT cache live in it). |
| plan → passes | `crates/ferrous-render/src/gpu.rs:4743-4801` | `Fx::run` per filtered layer, **at the source's own resolution** (`:4788`), `filter_passes` counted from passes actually drawn (`:4781`). Fusion on by default (`:3099-3101`, `:3531`), `FERROUS_NO_FILTER_FUSION=1` is the reference. |
| layer inputs / memo key | `crates/ferrous-render/src/lib.rs:87-120` (`Inputs`, `inputs_of`, `same_inputs`) | Frame identity (Arc ptr), size, transform, **and the `GpuFilter` list**. |

### 1.3 Where a preview of one source could come from

1. **The side render** — `GpuCompositor::compose_side(target, layers)` (`gpu.rs:5780-5828`), exposed as
   `Renderer::compose_to_target` (`lib.rs:528-537`). Full compose into the target ring's next slot,
   own submit, **no read-back**, no damage tiles, no prefix cache, no encoder work, and no counter but
   the passes it really draws (`prepare_side` `gpu.rs:4523-4531`, `record_side` `:5982-6052`).
   `CanvasTarget::Preview` keeps a `SideMemo` (`gpu.rs:104-109`, `:5817-5820`, `:5833-5849`), so an
   unchanged layer set costs **nothing**. The ring is allocated at the composing renderer's canvas
   size (`:1001-1039`, `:1012-1018`).
2. **The demand/compose gate** — `preview_target_due` (`crates/ferrous-engine/src/lib.rs:4039-4041`):
   composes only while a consumer holds the ring, with one exception (a generation that has never
   published gets one frame). The current caller is the studio block (`:5625-5691`) and it publishes
   `scene_layers(...)` → `compose_to_target(CanvasTarget::Preview, ...)`.
3. **The CPU source view** — `Engine::watch_source` / `source_view` (`:2435`, `:2444`), the render side
   at `:5728-5796`, ABI `ferrous_engine_watch_source` / `ferrous_engine_source_view`
   (`crates/ferrous-ffi/src/engine.rs:1262`, `:1312`). One item at `fit` scale, **30 fps, full canvas
   compose through the program renderer + BGRA read-back + per-pixel RGBA swizzle**. This is the
   source-projector path (`ui-qt/sourceprojectorwindow.h:24`).
4. **The shared ring protocol the pane would consume** — `ferrous_preview_shared_enable_target` /
   `_acquire_target` / `_release` (`crates/ferrous-ffi/src/preview.rs:282, 446, 505`), names
   `"program" | "preview" | "vertical"` (`parse_target`), `CanvasTarget::COUNT = 2` main-renderer
   targets plus `Vertical` (`gpu.rs:37-56`). Qt side: `EngineBridge::previewSharedEnableFor`
   (`ui-qt/enginebridge.cpp:5174`), `previewSharedAcquireTarget` (`:5344`), the `"preview"` consumer
   in `ui-qt/studiobridge.cpp:37`, the C1/C2 lease+prefetch cadence in `ui-qt/textureitem.cpp` and
   `studiobridge.cpp:847-923`.

---

## 2. Candidate routes and their cost models

Common assumptions, stated once:

- The pane is the A/B block that already exists: `FiltersPanel.qml:817-873` and
  `FiltersDialog.qml:832-922`, `implicitHeight = width * 9/16` in a ~300–400 px column, i.e.
  **~320×180 to 400×225 px on screen** at 100 % DPI (call it 320×180 = 0.058 MP below: **2.8 %** of a
  1080p canvas, **0.7 %** of 4K).
- "Published frame" = one ring publication. The `preview` target's default rate is 30 fps
  (`lib.rs:4927-4936`), the pane's driver paints at the ring's measured rate (C2 landed).
- Filter cost is **the same in every route**, because `Fx::run` is handed the *source* size
  (`gpu.rs:4788`): a 3-filter pointwise chain is **one fused pass at source resolution** —
  **measured** 0.081 ms/frame at 1080p (B5/P1-3), ~0.32 ms/frame at 4K (expected, ×4 pixels).
  A chain with a scroll (fusion barrier), or a second LUT/mask, is 2 passes. This is the single most
  important number for the decision: **no route removes it**, only a future "plan the chain at display
  size" optimisation does (not in scope here).
- Ring sizes (BGRA8, 3 slots, `3·w·h·4`, from `shared_target_vram`):
  1080p **23.7 MiB**, 1440p **42.2**, 4K **94.9**, 960×540 **5.9**, 640×360 **2.6**, 480×270 **1.5**.

### Route A — the selected item alone through the existing `preview` target

The engine composes a one-item scene (the projector's shape at `lib.rs:5743-5770`: item forced
`visible`, `fit` scale) into `CanvasTarget::Preview` with `compose_side`. The two sides are the *same
layer* with two plans: **before** = `filters: &[]`, **after** = the staged chain's plan. One ring, one
picture at a time, so A/B is a **toggle**, not a side-by-side split (§4.1).

| | Per published frame |
|---|---|
| Compose passes | 1 (`compose_passes +0.5/frame` on a 60 fps loop at 30 fps) |
| Filter passes | 1 fused (2 for a scroll/second-LUT chain) — **at source resolution** |
| Read-backs | **0** |
| VRAM | one ring: **23.7 MiB @1080p / 94.9 MiB @4K** + one pooled filtered intermediate at source size |
| Dock/dialog closed | 0 passes, 0 MiB (target disabled) |
| While open but no row expanded | 0 passes, ring MiB only (**allocation ≠ compose** — `MEASURE-PROJECTORS.md` §5.4) |
| Cost of the toggle | one full compose per flip (the memo invalidates because the plan differs), ≤ one publish interval of latency |

Engine change: a `preview` target *source selector* (`Studio(scene_idx) | FilterAb{...}`, replacing
the `studio` read at `lib.rs:5631`), the one-item scene, the staged chain, and a memo serial (§6).
**No `ferrous-render` change except one field** (`SideMemo.serial`, §6.5). The shell must arbitrate:
studio mode's pane and the A/B cannot both own `preview` — studio wins, the A/B block shows a reason.

**Falsifier:** if the measured side-compose GPU time per published frame is not ≈
`(fill estimate 0.01–0.03 ms @1080p) + (filter 0.081 ms)` within the gate's tolerance, or if the
`4k`/`encode` rows' `compose width` moves because `any_shared_wanted` (`lib.rs:4394-4402`) now pins
the program at base on a run that did not before, the route is not free and goes back to the budget.

### Route B — a dedicated small target for the A/B pair

A fourth `CanvasTarget` (`gpu.rs:26-66`, `SLOTS` 3→4) whose ring is allocated at the **pane's** size,
composed at 30 fps while a row is expanded.

| | Per published frame |
|---|---|
| Compose passes | 1, but at tile size: 320×180 is **2.8 %** of 1080p and **0.7 %** of 4K |
| Filter passes | still 1 fused **at source resolution** (unchanged — the dominant term) |
| Read-backs | 0 |
| VRAM | 1.5–5.9 MiB instead of 23.7/94.9 |
| Dock closed | 0 |
| Extra shell work | a fourth target name in `parse_target`, a fourth `[Option<…>; N]` in the compositor, a new Qt item class (`TextureItem` is fixed to `program`, `StudioTextureItem` to `preview`, `VerticalTextureItem` to `vertical` — `studiobridge.h:199-201`), and the same demand rule |

Cost of building it: ring size is created from the compositor's canvas size (`gpu.rs:1012-1018`), so
either `enable_shared_target_for` grows a size argument **and** `record_side`'s layer transforms are
scaled into it (`scale_transform`, `lib.rs:6831`, is the precedent), or a *second renderer* is created
at pane size — which is a **new wgpu device** for a 400 px thumbnail (the vertical canvas pays that
because it is a real output; a thumbnail is not).

**Why it is not first:** it saves ~90 MiB at 4K and ~8.2 MP of clear+quad fill per published frame at
4K (~2 MP at 1080p), but **not** the filter pass, and it costs a render-crate API change that another
lane owns this turn.
**Falsifier:** if the measured side-compose time for B is not within 10 % of the fill ratio
(tile px / canvas px) of A, fill was not the cost and B buys VRAM only — then the decision is a pure
VRAM question for the owner, not a GPU-time one.

### Route C — CPU-side preview (a genuine still, or the no-DX12 fallback)

`watch_source` + `source_view` as it exists today (`lib.rs:5728-5796`).

| | Per frame composed (it runs at 30 fps, not "still") |
|---|---|
| Compose passes | 1 **full-canvas** compose through the *program* compositor, which consumes B3 tiles and the B4 prefix and leaves the next program frame a full-compose fallback |
| Read-backs | **1 BGRA** (8.29 MB @1080p, 33.2 MB @4K) + a CPU swizzle over the fitted region |
| VRAM | 0 extra (it reuses the program canvas) |
| Program interaction | `force_base` (`lib.rs:4751-4762`, `:4757`) pins the program at base size while watching; the program's damage/prefix state is disturbed every tick |
| Dock closed | 0 (watch cleared) |

Legal only as the **non-DX12 fallback** or as a genuine one-shot still (compose once, read back once,
keep the RGBA in the dialog's `Image`), and it must be labelled as a still with a timestamp.
**Falsifier (this one is a gate, not a question):** if `readbacks`/`bgra_readbacks` per frame rise at
all while a ring is live and could serve the pane, route C is out — §3 gate 5.

### Summary

| | A (existing target) | B (tile target) | C (CPU) |
|---|---|---|---|
| Compose fill / published frame | canvas | tile (0.7–2.8 %) | canvas + program damage reset |
| Filter pass | source | source | source (CPU) |
| Read-backs/frame | 0 | 0 | **1 BGRA** |
| VRAM open | 23.7 / 94.9 MiB | 1.5–5.9 MiB | 0 |
| Toggle latency | 1 publish interval | 1 publish interval | one-shot only |
| Render-crate change | one memo field | new target + size + transforms | none |
| Works without DX12 | no (fallback = C) | no | yes |

---

## 3. Acceptance gates (all must hold, measured on the same binary pair)

1. **GPU-BUDGET: the app's GPU usage does not rise in the default state.** Four states on
   `pwsh -File tools/gpu-probe.ps1 -Launch` (per-engine 3D/Copy/VideoDecode/VideoEncode/
   VideoProcessing %, dedicated VRAM, frame time, missed frames), 60 s after a 10 s settle, at 1080p
   **and** 4K:
   (i) dialog closed — must be **flat** against the current build on every engine and on VRAM;
   (ii) open, no row expanded — flat on engines/composes, VRAM = one ring (allocation only);
   (iii) open, filtered row expanded on a **moving** source — the 3D rise must be ≤ the arithmetic
   cost of one side compose × 30/s (B5's 0.081 ms + 0.01–0.03 ms fill ≈ 2.7–3.3 ms of GPU work per
   second, i.e. ≈ +0.3 pp of 3D if that work were serialised at 100 % duty)
   and `Copy`/`VideoProcessing` must not move at all;
   (iv) the same on a 4K canvas, where the ring's 94.9 MiB is the number the owner signs off on.
   Repeat (i) and (iii) in GPU-BUDGET §1's **encoding** state (a 1080p60 record running), because that
   is the state the user cares about and the one where a new 30 fps consumer must stay off the
   `VideoEncode`/`Copy` engines entirely.
   A rise in (i) or (ii)'s composes, or any `Copy`/`VideoProcessing` movement, is a **stop**.
2. **Pipeline budget PASS.** `pwsh -File tools/pipeline-budget.ps1` — six scenes, PASS, and the
   `filters` row unchanged (work mean ≤ baseline × 1.20, `compose GPU` ≤ +0.5 ms, `filter passes`
   1.00/frame, `read-backs` unchanged) **with the A/B pane closed** (the gate's scene runs have no
   Qt shell at all, so the only thing that may move is a change to the shared render path).
3. **`render_bench` does not get worse.** `filters` and `studio` rows: work mean not worse than the
   recorded baselines (`filters` work mean 0.84 ms and `light` 2.28 ms in `MEASURE-PROJECTORS.md`
   §7 — the `studio` row has no recorded baseline yet, so record one **before** the change), and the
   *new* row
   (§5 step 7) reports the A/B shape explicitly: `compose passes`, `filter passes`, `read-backs`,
   `ring MiB`, side-compose GPU ms.
4. **The pane does not cost a second present.** `--bench` with the dialog open on a filtered row:
   `[qml] compositor fps ≤ 1.15 × ring fps`, `asks == paints`, presents per paint ≤ 1.2 — the C1/C2
   acceptance in `AUDIT-PREVIEW.md:57-61, 102-108`. A naive `setTexture` per frame or a 60 Hz driver
   regresses to 2.0× and fails this gate.
5. **No read-back added while the ring serves the pane.** `readbacks` and `bgra_readbacks` per frame
   (`PipelineCounters`, `gpu.rs:138-143`; printed as `pipe/frame` by `render_bench`) must be
   **identical** before/after with the pane open. This gate alone disqualifies route C for a live
   source.
6. **Pixels.** The A/B "after" picture must be the item's picture under the *same* plan the program
   uses: a new GPU test composes the item alone and compares it byte-for-byte with the same item
   composed as a one-layer canvas at the same size (the existing parity style:
   `fused_filter_chain_is_byte_identical_to_per_pass`, `gpu.rs:8208-8280`). The "before" picture must
   equal the same compose with an empty plan. Both are diffed against the *reference* (fusion off) too.
7. **`--verify` full run green**, including the preview, canvas-edit, GPU-reset (cases 250–259) and
   vertical-ring blocks, plus the new A/B case.

---

## 4. The UI/UX contract

### 4.1 One toggle, one picture

- **Exactly one control** in the expanded filter row: a `checkable` toggle in the block header next to
  Reset/Remove (the mockup's A/B block, `FiltersPanel.qml:817-873`). No second button, no slider, no
  drag divider: with route A there is only one picture at a time, so a split view would be a lie.
- Semantics: **checked = "showing the original (A)"**, unchecked = "showing the filtered picture (B)".
  Default **B** on every open (the pane's job is to show the effect you are editing).
- The pane's caption must name the picture on screen, replacing today's two simultaneous labels
  (`FiltersPanel.qml:831-851`, `FiltersDialog.qml:884-906`):
  A → `A · ORIGINAL — {source}`; B → `B · FILTERED — {chain summary}`. One label, never both.
- **Same scale and position in both**: the pane draws the ring scaled to fit (`PreserveAspectCrop` as
  today); the item is composed at its canvas placement with the same `Transform` in both sides, so
  flipping the toggle cannot move, resize or re-crop the picture. The divider and the second label
  are removed from the layout (the mockup's split survives only as the two labels' *positions*).
- **The chain compared is the staged one**, not the applied one (§4.3) — otherwise dragging a slider
  would not move the picture.
- `media == "audio"` (the segmented control, `FiltersPanel.qml:256-265`): the block is replaced by
  `Audio filters have no picture` — honest, and it withdraws the request.

### 4.2 Keyboard and a11y

- The toggle is a real Tab stop: `activeFocusOnTab: true`, `Accessible.role: Accessible.CheckBox`,
  `Accessible.name: qsTr("Compare the original and the filtered picture")`,
  `Accessible.description` = the current side and, when relevant, the reason it is unavailable
  ("Unavailable: the studio preview is showing the staging scene", "Unavailable: this chain includes
  a plugin filter", "The background-removal model is still loading; A and B are identical for now").
- `Keys.onSpacePressed` / `Keys.onReturnPressed` flip it, exactly like the `PowerKey`
  (`FiltersPanel.qml:202-208`). Focus ring uses `Theme.focusRing` (the grip's treatment,
  `:613-621`).
- **No new global hotkey.** A hotkey is a product decision (and a collision surface with the existing
  keybind set); the toggle needs focus, which is what a comparison control should need anyway.
- The pane itself is not focusable and carries no `Accessible.name`; the label text is the
  accessible description of the picture, and `--verify` asserts it matches the side.

### 4.3 Staged chain: the picture follows the edit

The request the shell sends is `(item_id, staged chain JSON, side)`. Rules:

- Every accepted local edit bumps a local `previewSerial` and schedules at most **one** engine update
  per 100 ms (coalesced; the pane publishes at 30 fps, so nothing is lost).
- An edit the crate **refuses** (invalid patch, `filtersBridge.lastError` set) does not change the
  chain, so the picture stays valid — the pane is not marked stale; the row's existing error line is
  the explanation.
- A *valid* chain whose plan the engine cannot run (plugin step, `plan` → `None`) or whose steps are
  omitted (LUT failed to load, matte not ready) is the **unsupported** case: the pane keeps the last
  picture it *can* show and shows a `stale` badge plus the reason; it never presents an old picture
  as the new chain's result (§6.6).
- Apply writes the chain to the scene (`ferrous_source_update_json`) and bumps the serial once more;
  the pane must not flicker, because the plan is identical and the memo serves the same slot.

### 4.4 Unsupported filters — the exact states

| Chain state | Pane | Caption / a11y |
|---|---|---|
| All filters disabled / all identity (`filters.rs:589`) | live, A == B | `B · FILTERED — no visible change` |
| Plugin filter present (`plan` → `None`) | **no live pane**; a one-shot CPU still only on explicit request | `This chain runs on the CPU; no live comparison` |
| LUT path missing/unreadable | live, the LUT step is absent | the row's error text (already shown) + `without the LUT` |
| Background removal, no mask yet | live, matte step absent | `the model is still loading; A and B are identical for now` |
| Non-DX12 / software GPU (`shared_preview_supported`, `gpu.rs:971-983`) | no ring; a labelled ≤ 5 fps CPU feed or a still | `Live comparison needs Direct3D 12; this is a CPU preview` |
| Studio preview pane on screen | no A/B (studio owns `preview`) | `Unavailable while the studio preview is showing` |
| Source has no frame yet | empty state | `Waiting for the first frame` |

### 4.5 While the pane is not on screen

- **Closed dialog / closed dock / dock in a background tab / row collapsed / window minimised**: the
  shell withdraws the request; the engine **disables the `preview` target**, so the ring is freed
  (`disable_shared_target`, `gpu.rs:1042-1056`) and `preview_target_due` composes nothing
  (`lib.rs:4039`). Cost: 0 passes, 0 MiB. This is the demand rule of `AUDIT-PREVIEW.md:462-466`;
  C4's finding (`AUDIT-PREVIEW.md:178-208`) is a hole in it and must not be copied.
- The last picture is **dropped**, not frozen: reopening enables a new generation (one compose), and
  the pane shows the empty state until that frame arrives. No stale picture survives a close.
- Toggle state resets to B; the selected source and its staged chain survive (they live in
  `filtersBridge`), so nothing the user typed is lost.

---

## 5. Implementation sequence (each step is a branch, owner named)

**Step 1 — engine: a `preview` source selector** *(owner: engine lane; `crates/ferrous-engine/src/lib.rs`)*
Replace the `studio` read at `:5631` with `enum PreviewSource { Studio(usize), FilterAb { item_id, side } }`
from `Shared`; in the `preview_ring_due` branch build the one-item scene exactly like the projector
path (`:5743-5770`: clone, `visible = true`, `fit`), and `compose_to_target(CanvasTarget::Preview, …)`.
Add the previewed id to `shown_items_for` (`:971`) and to `force_base` (`:4757`) only while requested.
Gate: studio mode unchanged (`render_bench studio` row identical); A/B with no request = 0 composes.

**Step 2 — engine: the staged chain and the shared matte** *(owner: engine lane;
`crates/ferrous-engine/src/lib.rs` `CachedSource`, `crates/ferrous-render/src/filters.rs`)*
Add `filters_preview: VideoFilterChain` per item, fed from the staged chain. **Do not plan the staged
chain on the applied chain's object** — one-entry LUT cache (`filters.rs:429`) would reload two files
alternately every frame, and the matte worker's params (`matte.rs:64-76`) would flip per frame.
Share the matte worker and its mask between the two chains (an `Arc<Shared>` handle, or `plan_with`
taking `&mut MatteWorker`); assert **one** `background-removal` thread per item.
Gate: `filters.rs` tests unchanged; a new test that two chains with different LUT paths do not reload.

**Step 3 — engine: the memo serial** *(owner: engine lane; `crates/ferrous-render/src/gpu.rs`)*
`SideMemo { generation, serial, inputs }` (`:104-109`, `:5817`, `:5833-5849`); `compose_side` gains a
`serial: u64` (0 for studio). A staged-chain update bumps the serial, so an accepted edit forces one
compose even when the plan compares equal (LUT file rewritten in place, §6.5). One field and one
argument; studio's call sites pass 0.

**Step 4 — FFI** *(owner: engine lane; `crates/ferrous-ffi/src/engine.rs`, `include/ferrous.h`,
`crates/ferrous-ffi/src/error.rs` ABI minor bump, `crates/ferrous-ffi/tests/abi.rs`)*
```
ferrous_engine_filter_preview_json(handle, item_id, chain_json, side /*0=A,1=B*/, active, out_json)
```
→ `{"ok":bool,"side":0|1,"serial":n,"stale":bool,"reason":"…"}`; `item_id = 0` or `active = 0` clears.
Doc style and error codes follow `ferrous_engine_watch_source` (`:1243-1283`). No new target name in
route A, so `preview.rs` is untouched.

**Step 5 — Qt bridge** *(owner: Qt lane; `ui-qt/filtersbridge.{h,cpp}`)*
`Q_PROPERTY` `previewAvailable/previewSide/previewStale/previewReason/previewSerial`; 100 ms coalescer;
send on `setSourceId`, on every accepted edit, on Apply, on side flip; `previewSide` resets to 1 (B) on
open. `report()` gains the A/B fields (the verify case reads them, `VerifyHarness.qml:2012`).

**Step 6 — Qt pane** *(owner: Qt lane; `ui-qt/filterabbridge.{h,cpp}` (new), `ui-qt/filtersdialog`/
`filterspanel` QML, `ui-qt/Main.qml` demand)*
Reuse the **preview-target node** rather than copying the fence protocol: generalise
`StudioTextureNode`/`StudioTextureItem` (`studiobridge.h:199-201`, `studiobridge.cpp:847-923`) into an
`EngineRingItem` parameterised by a controller interface (acquire / release / target name), and make
`StudioBridge` one implementation. Keep the C1/C2 properties: two leases, `afterFrameEnd` prefetch,
driver paced at the ring's fps, 8-frame retirement. Demand binding in `Main.qml` next to the
`paneVisible` family (`:482-523`), using the **guest panel's** `visible` — KDDW keeps a closed dock's
item visible, and a non-current tab reports false on the panel (`:492-495`):
`(filtersDialog.visible || filtersPanel.visible) && root.visible
&& root.visibility !== Window.Minimized && selectedIndex >= 0 && media === "video" && !studioPaneShowing`.
Gate: §3 gate 4; the dialog is a non-native `Popup` in the same window (`FiltersDialog.qml:119-131`), so
the node's window must be asserted in the verify case (C7's churn path).

**Step 7 — measurement row** *(owner: engine lane; `crates/ferrous-engine/examples/render_bench.rs`,
`tools/pipeline-budget.ps1` optional)*
A `filters-ab` scene: one filtered item in a second scene, the `preview` target enabled at 30 fps,
one consumer held, and the same three states as the projector rows (`closed` / `enabled-not-held` /
`held`), printing `compose passes`, `filter passes`, `read-backs`, `ring MiB`, side-compose GPU ms and
the program `compose width`. This is the row the decision table quotes. No engine source change.

**Step 8 — verify + docs** *(owner: whoever lands it; `ui-qt/VerifyHarness.qml` case 160 extension,
`docs/GPU-BUDGET.md` §2 table + §5 note, `docs/PIPELINE-REBUILD-BRIEF.md` §5 Result line,
`docs/BEYOND-OBS.md` §8 log)*
Case 160 already drives the filter chain; add: open the dialog on a filtered item, assert
`previewAvailable`, flip the toggle, assert the side and the caption, capture
`dockLayout.captureRoot(verifyDir + "/85-filters-ab.png")` for each side, close and assert the
request was withdrawn and the ring disabled. Add a tabbed/background-dock case (C4's hole).

**Do not** touch `app/` (egui), `release/`, `dist/`, or another lane's files in this turn.

---

## 6. What in the current filter path would make A/B wrong, and how this avoids it

1. **The plan is fused, so "N filters" ≠ "N passes".** `Fx::run` fuses pointwise chains into one
   Uber-shader pass with an 8-op descriptor and *drops identity steps* (`filters.rs:589`,
   `gpu.rs:4743-4801`; B5). Consequence: the A/B "after" picture is not "the chain applied one by
   one" — it is the same fused result the program shows, which is exactly what parity requires
   (`fused_filter_chain_is_byte_identical_to_per_pass`). The cost model reads `filter_passes`, never
   `filterCount`.
2. **A scroll is a fusion barrier and a wall clock.** `GpuFilter::Scroll.dx/dy` come from
   `self.start.elapsed()` (`filters.rs:560`), so the plan differs every frame: the memo never hits
   and the pane composes every published tick while a scroll is in the chain. Correct, but it is the
   one chain whose A/B is *not* free when idle — the row's cost line must say so, and the budget
   table needs the scroll variant.
3. **A LUT's identity is the `Arc`, not the file.** `GpuFilter::Lut` equality is `Arc::ptr_eq` and
   the chain caches one `(path, Lut3d)` (`filters.rs:429, 566-583`). Two consequences: (a) planning
   the *staged* chain on the *applied* chain's object would thrash that one-entry cache, reloading a
   `.cube` from disk every frame — hence a second chain per item (step 2); (b) a LUT file rewritten
   in place **in the same path** yields an equal plan and a stale picture — hence the memo serial
   (step 3), which forces one compose per accepted edit.
4. **A matte's identity is `mask.version`, and its cost is a model thread.**
   `GpuFilter::Matte` equality compares `mask.version` (`filters.rs:327-338`) and the mask is produced
   by a per-chain `MatteWorker` (`matte.rs:50-85`, ONNX inference on a background thread). A second
   chain naively created for the preview would run a **second model**. Design: share the worker/mask
   between the applied and staged chains; the memo then invalidates on the shared `version`, so the
   pane follows the same mask the program uses (no A/B where A is this frame's mask and B the last).
5. **The memo's key is the layer list, and it is missing one key A/B needs.**
   `SideMemo` compares `(frame Arc, w, h, transform, GpuFilter list)` (`lib.rs:111-120`,
   `gpu.rs:5846-5848`). It does **not** key on *which side* is being shown — that is fine: the plans
   differ, so the sides differ, and when the plan is empty on both sides A == B is the correct picture.
   It does not key on a chain serial, which is the gap (fixed by step 3). It also does not key on the
   item id: two items with identical frames, transforms and plans produce the same picture, which is
   correct by definition, not a bug to fix.
6. **Stale picture paths, and their guards:**
   - *Staged vs applied*: sending the applied chain would make the pane show what is on air, not what
     is being edited. The request carries the staged chain; the pane's badge is driven by
     `previewSerial` vs the local one, and an engine `stale:true` (unsupported/omitted step) is shown
     as a badge, never as a normal picture (`§4.3`).
   - *Program-memo coupling*: reusing the program's plan for the A/B would tie the pane to whether the
     program composed this frame and to B3/B4 memo state (a frozen scroll offset, an older mask).
     The A/B target plans its own chain once per published frame.
   - *Generation changes*: canvas resize, settings apply, device loss and target re-enable all create a
     new ring generation and null the memo (`gpu.rs:1019-1028`, `:1049-1051`). The Qt node re-opens by
     generation (C7) and the pane clears to the empty state on a generation change, so a picture from
     the old canvas size can never be shown at the new size.
   - *Hidden sources*: `shown_items_for` skips invisible items (`lib.rs:994-1000`), and a stopped source
     has no frames. The A/B id is added to the shown set while requested and the item is forced
     `visible` in its one-item scene, like the projector path (`:5748`).
   - *Black background, not the scene*: the side render clears to black and draws the one layer, so a
     chroma key shows black where the scene would show other layers, and the item's blend mode applies
     over black. That is the correct *filter* comparison and must be stated in the caption, not
     "fixed" by trying to compose the scene.
7. **`any_shared_wanted` pins the program compose at base size** (`lib.rs:4394-4402, 4751-4762`;
   measured effect: `MEASURE-PROJECTORS.md` §5.1 — `projector-idle` prewarm composes 1920×1080 instead
   of 1280×720 and doubles read-backs). A/B therefore costs P0-6's output-res compose *only* on a shell
   that has no other ring live; the usual shell already has the program preview ring requested, so the
   marginal cost is zero — **and the bench must show that clause, not assume it** (§3 gate 1(iv)).

---

## 7. Commands to measure it

```powershell
# 0. Baseline first, on the current build, with the A/B pane not existing yet.
#    These are the numbers the change is compared against and recorded in the PR/Result line.
cargo test --workspace                                   # must be green before and after
pwsh -File tools/pipeline-budget.ps1                     # writes/reads the six-scene baseline (PASS)
cargo run --release -p ferrous-engine --example render_bench -- 30 gpu filters
cargo run --release -p ferrous-engine --example render_bench -- 30 gpu studio
cargo run --release -p ferrous-engine --example render_bench -- 30 gpu 4k

# 1. The side-compose shape today (the "cost C" of one 30 fps preview-target compose at canvas
#    size, one consumer held). `projector1` is the upper bound: one distinct 2-layer scene.
#    Once step 7 lands, `filters-ab` replaces it with the real one-item shape.
pwsh -NoProfile -File tools/pipeline-budget.ps1 -Projectors -Runs 1 -Seconds 10 `
  -Scenes light,projector1 -Exe target\release\examples\render_bench.exe
$env:FERROUS_GPU_STATS = "1"   # so the side compose's own timestamp is collected
target\release\examples\render_bench.exe 30 gpu filters-ab   # after step 7
Remove-Item Env:FERROUS_GPU_STATS

# 2. Per-engine % and VRAM, the four GPU-BUDGET states, with the real shell.
#    (i) closed, (ii) open + no row expanded, (iii) open + filtered row on a moving source.
$env:QT_ASSUME_STDERR_HAS_CONSOLE = "1"
pwsh -File tools/gpu-probe.ps1 -ExePath "ui-qt\build\ferrous_qt.exe" -Launch -Csv target\ab-closed.csv
pwsh -File tools/gpu-probe.ps1 -ExePath "ui-qt\build\ferrous_qt.exe" -Launch -Csv target\ab-open.csv
#    for (iii) drive it by hand (or a --verify case): Properties -> Filters on a webcam, expand a
#    filtered row, leave the toggle on B; repeat at 4K video settings.
#    Gate: (i) and (ii) flat on every engine and on VRAM; (iii) 3D rise <= ~0.3 pp, Copy and
#    VideoProcessing unchanged; VRAM = one ring (23.7 MiB @1080p / 94.9 MiB @4K).

# 3. The pane's second-present gate (C1/C2 acceptance).
ui-qt\build\ferrous_qt.exe --bench 2>&1 |
  Select-String '\[qml\] compositor fps|shared-preview-stats|\[texture\] engine shared frame'
#    with the dialog open on a filtered row: compositor fps <= 1.15 x ring fps, asks == paints,
#    presents per paint <= 1.2.

# 4. No new read-back while the ring serves the pane.
target\release\examples\render_bench.exe 10 gpu filters 2>&1 | Select-String 'pipe/frame'
#    readbacks / bgra per frame must be identical to step 0's line.

# 5. Pixels: the A/B sides against the same item composed as a canvas.
cargo test -p ferrous-render --release fused_filter_chain_is_byte_identical_to_per_pass
cargo test -p ferrous-render --release identity_filters_run_no_pass_and_match_the_plain_layer
cargo test -p ferrous-ffi  --release filter_preview                      # new ABI test (step 4)
cargo test -p ferrous-engine --release filter_ab_compose_matches_the_program   # step 1/3

# 6. The gate.
pwsh -File tools/pipeline-budget.ps1                     # PASS, no new regression
ui-qt\build\ferrous_qt.exe --verify --verify-dir ui-qt\build\verify   # full evidence run
```

Knobs that matter for the rows: `FERROUS_NO_FILTER_FUSION=1` (the per-pass reference),
`FERROUS_GPU_STATS=1` / `FERROUS_PERF_LOG=1` (side-compose timestamp and `pipe/frame`),
`FERROUS_NO_DAMAGE=1` / `FERROUS_NO_STATIC_PREFIX=1` (to prove the A/B does not disturb the program's
tile/prefix state).

---

## 8. Evidence still owed

| Evidence | Why it cannot be produced here | Where it goes |
|---|---|---|
| `gpu-probe` per-engine table, 4 states × (1080p, 4K), pane open/closed | needs the built shell and the fix out of the way | PR + `GPU-BUDGET.md` §2 row |
| Side-compose GPU ms per published frame (the `filters-ab` row) | needs step 7; `projector1` is the stand-in upper bound | `MEASURE-PROJECTORS.md`-style table |
| Process dedicated VRAM delta at 4K (the 94.9 MiB ring) | `render_bench` prints the allocation, not process VRAM | `gpu-probe` CSV |
| `--bench` presents-per-paint with the dialog open | needs the shell + the new item | `AUDIT-PREVIEW.md` C1 line |
| The **second machine**: non-DX12/software adapter → no ring, route C only (a labelled ≤ 5 fps CPU feed or a still — no ring exists, so gate 5 is not violated), no crash | needs that machine | a new row in the same table |
| 30-minute soak with 10 open/close cycles: VRAM returns to baseline, one lease release per cycle, flat WS (`AUDIT-PREVIEW.md` C7/C8 measures) | needs a run | PR |
| The scroll-chain variant (memo never hits) | needs the row with a scroll filter | PR |
| A11y/DPI: 100 % and 150 %, toggle reachable by Tab, caption matches the side | needs the shell | `A11Y-DPI-PASS.md` checklist |

---

## 9. Decisions this document makes (so the next lane does not re-decide)

1. **Route A ships first**, on the existing `preview` target and `SideMemo`; route B only if the 4K
   ring/fill line fails the owner's product call; route C is the no-DX12 fallback and a one-shot
   still, never a live CPU feed while a ring exists.
2. **One picture, one toggle.** No split view, no divider drag. Both on-screen labels are replaced by
   one caption naming the side currently shown.
3. **The compared chain is the staged one**, coalesced to one update per 100 ms, and the picture is
   never claimed to be newer than it is (`stale` badge + reason).
4. **The A/B plans its own chain** (a second `VideoFilterChain` per item, sharing the matte worker),
   and the memo gains a serial so an accepted edit always redraws.
5. **Demand rule:** requested only while the pane is on screen (dialog open, or dock open **and** its
   tab active), window visible, a video row expanded, and studio mode's pane not on screen; otherwise
   the target is disabled and the ring freed.
6. **No new global hotkey**; the toggle is a Tab stop with Space/Return.
7. **Nothing about the program picture changes**: the A/B never reads back, never touches the
   program's damage/prefix state, and never composes into the program ring.
