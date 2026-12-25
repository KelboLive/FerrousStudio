# AUDIT — render pipeline (compositor + compose loop)

**Status:** audit only. Nothing built, nothing run, no code changed. One new doc (this one).
**Date:** 2026-12-07. **Tree:** `ui/modern-shell`, working tree as it stands.
**Scope:** `crates/ferrous-render/**` (`gpu.rs`, `gpufx.rs`, `lib.rs`, `shared.rs`, `transitions.rs`) and the
compose loop in `crates/ferrous-engine/src/lib.rs` (`fn render_loop`; the gather helpers
`scene_layers`/`compose_nested`/`compose_vertical`/`attribute`; `apply_settings`).
**Method:** code reading plus arithmetic on resolutions and bytes. Nothing here is a GPU trace.
Numbers are labelled **measured** (quoted from `docs/`), **arithmetic** (resolution × format × fps) or
**unmeasured**.

**Line numbers — read this before grepping.** They are the state of the tree as read on 2026-12-07
(~22:40), and that tree did not hold still: `crates/ferrous-render/src/gpu.rs`,
`crates/ferrous-render/src/lib.rs` and `crates/ferrous-engine/src/lib.rs` were edited repeatedly by other
tasks while this audit ran (a hardware-cursor invert path, an additive multiview window-texture path, NV12
doc/param changes), and `gpu.rs` gained well over a hundred lines in the NV12 region alone between two
readings minutes apart. **Treat every number as a hint, not a locator.** Each citation names the function or
quotes the line it means, which is the durable anchor:

```powershell
rg -n "fn sample_rgb|fn fs_uv|fn blit_canvas_to|fn build_prefix|let shared_target = self.shared_live" crates/ferrous-render/src/gpu.rs
rg -n "main_reasons|shared_on = program_ring_due|v_ring_only" crates/ferrous-engine/src/lib.rs
```

R1, R2, Q1 and Q3 were re-confirmed live against the tree at the end of the audit; the two whose region was
moving under it (**Q1**, **Q3**) say so in their own text.

**Read first / not repeated here:**
[`AUDIT-ENCODE.md`](AUDIT-ENCODE.md) §A (program/encode: A1 studio read-back, A2 vertical NV12, A3 Lanczos,
A4 aux composes draining the pipeline, A5 NV12-MRT, A6 read-back allocations) and §B (preview/studio/
vertical: B1-B7); [`AUDIT-ENCODE-OUTPUT.md`](AUDIT-ENCODE-OUTPUT.md) (E1-E14: encoder sessions, the canvas
copy chain, rate control, timing, failure handling — including **E5** "NVENC session init runs on the render
thread" and **E2** "an in-process encoder forces the canvas back to base", which are the encoder side of
R7/R13 and are not repeated here); [`AUDIT-PREVIEW.md`](AUDIT-PREVIEW.md) C1-C11 (Qt consumer side);
[`MEASURE-PROJECTORS.md`](../../MEASURE-PROJECTORS.md) (projector rows and the flat gate);
[`RESULTS-PERF-BATCH.md`](RESULTS-PERF-BATCH.md) (the current `render_bench`/`pipeline-budget` table);
[`PIPELINE-REBUILD-BRIEF.md`](../../PIPELINE-REBUILD-BRIEF.md) §6/§7 (binding) and
[`GPU-BUDGET.md`](../../../GPU-BUDGET.md) (binding).

**What this audit adds.** AUDIT-ENCODE already covers the *consumers* of the canvas (studio, vertical,
preview, aux). This one is about **what the compositor itself records per frame** and **what the loop does
around it**. Findings **R1-R14** are new; each says which known item it overlaps so nothing is re-reported.
The list is ordered by severity; the R-numbers are stable ids, which is why **R13** appears third.
Section §2 (Q1-Q3) is quality/correctness of the hot path, where the brief asks for parity evidence before a
pixel moves.

---

## 0. Ground truth used below

| Constant | Value | Where |
|---|---|---|
| Canvas format | `Bgra8Unorm`, gamma-space blend (by design) | `gpu.rs:4306`, `gpu.rs:693`, brief §3.2 O2 |
| 1080p BGRA frame | 8 294 400 B = **8.29 MB** | arithmetic |
| 4K BGRA frame | 33 177 600 B = **33.18 MB** | arithmetic |
| 1080p NV12 | Y 2.07 MB + UV 1.04 MB = **3.11 MB** | arithmetic |
| Damage tile | 32 px → 2040 tiles @1920×1080, 3600 @2560×1440, 8160 @3840×2160 | `gpu.rs:2477` |
| Ring | 3 slots, `Bgra8`, **`COPY_DST` is set** | `shared.rs:442-445`, `RING_SIZE` `shared.rs:272` |
| Read-back slots | 2 (one in flight) | `gpu.rs:3435`, `reconfigure` `gpu.rs:4316` |
| Wait limit / stale pending | 3 s / 250 ms | `gpu.rs:7011`, `gpu.rs:7021` |
| Current bench rows | light 2.12, static 0.72, filters 0.79, heavy 4.54, 4k 6.39, encode 0.83, studio 3.03 ms; static 3.91 % damage tiles; heavy 680 tiles | **measured**, `RESULTS-PERF-BATCH.md:11-26` |

Two structural facts drive nearly every finding:

1. **There is exactly one canvas texture.** `GpuCompositor::target` (`gpu.rs:3434`) is the only compose
   surface; the two "slots" are *read-back buffers*, not canvases (`gpu.rs:6985-7007`). Pipelining therefore
   cannot survive a second composition in the same frame (R13).
2. **The canvas is only re-composed when something is wrong with it.** B3 keeps it (`LoadOp::Load` +
   scissor, `gpu.rs:6695`, `6707`), B4 replaces its bottom run with one atlas quad (`gpu.rs:5952-5958`), and
   `PrefixPlan`/`TilePlan` are decided *before* any texture is touched (`gpu.rs:5031-5096`). Any change that
   invalidates `canvas_fresh` (5468) or `last_layers` (5469) silently turns the whole frame back into a full
   compose — that is the lever most of §1 pulls.

---

## 1. Ranked findings

**Status labels.** Each finding's status block says one of two things, and the difference matters when
reading its numbers:

* **LANDED** — the change was implemented in the push that wrote the block.
* **IMPLEMENTED EARLIER, MEASURED NOW** — the mechanism was already in the tree when the block was
  written; the push added the missing evidence (a parity test, a bench row, a counter). The code did
  not move that night, so the "after" numbers describe a tree that may predate it.

This batch (2026-12-08) is mostly the second kind: R1, R3, R4, R5, R6, R8 and R9 had their mechanisms in
place already and were measured (and, for R8/R9, partly extended) here.

### R1. The program ring's rate gate throttles *publication* but not *composition* (HIGH)

- **What happens.** `SharedPreviewConfig::max_fps` for the Program target gates `program_ring_due`
  (`engine/lib.rs:5502-5513`) and `shared_on` (`:5514-5517`), and `set_shared_preview_live(shared_on)`
  (`:5517`) is what makes `record` draw into the ring slot (`gpu.rs:5828`, `5850`). But the *idle* decision
  uses the **request**, not the due flag: `main_reasons[1] = shared_wanted` (`engine/lib.rs:5285`), and
  `main_idle = !main_reasons.iter().any(..)` (`:5296`). So on a frame where the ring is not due, the loop
  still composes the program canvas in full and publishes nothing.
  The vertical canvas does have the fix — `v_ring_only && !v_ring_due ⇒ return vertical_last.clone()`
  (`engine/lib.rs:5905-5913`) — the program canvas has no equivalent.
- **Cost.** On a *moving* scene each skipped-publication frame is a **full** compose, not a tile compose:
  every tile is damaged, so `marked * 2 >= total` falls back (`gpu.rs:5549`), i.e. `1.00` extra compose pass
  per gated frame plus its submit and its `prepare` (uploads + filter passes). At a 60 fps loop and a 30 fps
  ring that is **+60 composes/s of pure waste**. This is the most likely explanation for the note in
  `enginebridge.cpp:5418-5421` ("its measured saving could not be separated from window occlusion"): the
  lever never reduced the compose count, only the publications.
- **Proof.** Needs a Program-ring row in the bench (the bench only ever enables the *Preview* target,
  `render_bench.rs:728-772`; no scene enables `CanvasTarget::Program`). Prerequisite: a `ring` scene that
  enables Program at `FERROUS_BENCH_RING_FPS` and holds one consumer (~30 lines, mirrors `:728-753`), then
  compare the `compose passes` field (`gpu.rs:402-465`) at `FERROUS_BENCH_RING_FPS=60` vs `=30`. Meanwhile it
  is observable today with `FERROUS_PERF_LOG=1` in the Qt shell + `FERROUS_PREVIEW_RING_FPS=30`: `compose
  passes` must fall by half; if it does not, R1 is confirmed.
- **Fix (S, one file).** Mirror `v_ring_only`: a `program_ring_only` (ring is the sole consumer: no output,
  no Link, no vcam, no studio, no transition, no encoder, no `main_due`) plus a `program_last` picture that
  is re-used on non-due frames, exactly like `vertical_last` (`engine/lib.rs:4737`, `6016-6018`). The
  `main_reasons[1]` entry becomes `shared_on`.
- **Must not break.** §7.5 (idle stays idle, memoised stays memoised — this *is* that invariant applied to
  the program canvas), §7.1 (no new wait), §7.9 (one program composition feeds all outputs — the gate must
  include every other consumer, or an output silently loses frames). GPU-BUDGET: **no-increase** (removes
  composes).

> **Status (2026-12-07): LANDED.** `ring_is_the_only_main_reason` (`engine/lib.rs`, next to
> `studio_costs_program_readback`) is the gate, `MAIN_REASON_RING` names the slot, and `render_loop` now
> skips the program compose on a not-due frame when the ring is the only reason (`program_ring_skip`,
> reusing a `program_last` picture; cleared while a transition runs and size-checked on every reuse).
> `main_reasons[1]` deliberately still reports the ring *request*: `main_idle` also decides
> `CanvasUse` (which sources run), so throttling it would stop a 30 fps ring's sources on every other frame.
> - Tests: `program_ring_gate_tests` (4 cases: the ring alone may skip; every other reason alone keeps the
>   compose; the ring + any consumer keeps it; the list slot is pinned so a reorder cannot move the gate).
> - Arithmetic, 1080p, 60 fps loop, `FERROUS_BENCH_RING_FPS=30`: `target_due` is true every second frame, so
>   **60 → 30 program composes/s**, and `compose passes/frame` **1.00 → 0.50**. Each saved frame is a full
>   1920×1080 compose (the `ring` scene's full-canvas source is new every frame, so B3's 50 % rule falls back
>   to a full pass): ~8.29 MB of fill, one layer draw and one submit, so ~**249 MB/s of fill and 30
>   submits/s** are gone. A static scene saves the 0-tile pass, its submit and a `prepare` instead (smaller:
>   the publication copy only runs on due frames, which still compose).
> - Perf log: `main canvas rendered %` now counts *composes* (a skip frame is not rendered), while the
>   reasons array still reports the ring's **demand** at 100 % — so the two numbers no longer contradict
>   each other on a rate-capped ring.
> - Bench: new `ring` scene (`render_bench ring`, `FERROUS_BENCH_RING_FPS=60|30`) — the **Program** target at
>   the capped rate, one consumer held, CPU preview off, so the ring is the only consumer. Gate: `compose
>   passes/frame` ≈ `ring_fps/60` (0.50 at 30, 1.00 at 60) with `canvas copies/frame` unchanged (it follows
>   the publication rate, not the compose rate).

> **Measured 2026-12-08 (dev profile, `render_bench -- 10 gpu ring`, RTX 4070 Ti SUPER, 1920×1080,
> 60 Hz loop, `FERROUS_PERF_LOG=1`, 10 s).** The gate above is in the tree; the number was not. A/B on
> the same tree: `ring_frame`'s `skip_compose` forced `false` (publication gated, composition not) vs as
> landed. Program ring the only consumer, ring at 30 fps.
>
> | per frame | before (compose not gated) | after |
> |---|---|---|
> | `compose passes` (submissions) | 1.00 | **0.50** |
> | `compose draws` (compositions) | 1.00 | **0.50** |
> | `composes skipped` (`compose_skips`) | 0.00 | **0.50** |
> | program ring published / gated | 0.50 / 0.50 | 0.50 / 0.50 |
> | `canvas copies` (publications) | 0.50 | 0.50 |
> | **compositions per publication** | **2.00** | **1.00** |
> | `main canvas rendered` | 100 % | 50 % |
> | `gpu busy` | 1.88–1.99 ms/s (compose 1.33–1.48) | **1.13–1.28 ms/s (compose 0.63–0.64)** |
> | render-thread `work mean` | 2.57 ms | **1.21 ms** |
>
> `layer draws` 3.00 → 1.50, `ts resolves` 2.00 → 1.00, `ts reads` 1.00 → 0.50, `prefix misses` 1.00 →
> 0.50, `fallbacks` 1.00 → 0.50; VRAM unchanged (17 MB process, 8 MB canvas). Reference row, same tree
> with the ring at 60 fps: 1.00 passes / 1.00 draws / 0 gated, `gpu busy` 2.30–2.53 ms/s, work 2.34 ms —
> so the 30 fps row is exactly half the compositions and half the compose GPU time, and no publication
> is fed a stale picture (compositions per publication is 1.00, not 2.00).
>
> **What still composes every frame, and why.** Anything in `MAIN_REASONS` other than the ring alone:
> the CPU preview read-back (each requested frame is read back), an output (its encoder consumes the
> frame it is asking for), a composing Link sender, the virtual camera, studio mode, a live transition
> (the mix needs both scenes), a GPU encoder (it copies the canvas per submitted picture) and a
> non-vertical extra output. Also the first frame after a resize or a device rebuild: `program_last`
> is size-checked, so nothing is reused across a canvas change. The vertical canvas and the preview
> target are separate images with their own gates (`v_ring_only`, `target_due`), untouched here. On
> those frames the ring's publication is still suppressed and counted (`ring_gated` > 0,
> `compose_skips` = 0).
>
> - Counters (R11): `compose_skips` is counted by the loop, from `ring_frame` — the same function the
>   gate reads, so the counter cannot count something the compositor did not skip; `ring_publishes` and
>   `ring_gated` split the ring's frames into published and suppressed. `pipe/frame` now reads
>   `compose passes 0.50 (0.50 draws)` and `program ring 150 published, 151 gated, 150 composes skipped`.
> - Tests: `a_30_fps_ring_in_a_60_hz_loop_composes_30_frames` (60 frames → 30 published / 30 gated / 30
>   skipped / 30 composed), `a_60_fps_ring_composes_every_frame`,
>   `a_transition_or_an_encoder_keeps_every_frame_while_the_ring_is_gated`,
>   `an_idle_loop_counts_nothing`, `a_resize_keeps_the_compose_until_a_picture_matches`, plus
>   `the_summary_says_composed_from_published_from_skipped` and `an_unchanged_scene_costs_no_compose_draw`
>   in `ferrous-render`.


---

### R2. A tile-mode frame publishes by copying the whole canvas with a full-screen **3D** pass — and clears it first (HIGH)

- **What happens.** When B3 keeps the canvas (`tile_mode`/`compose_to_canvas`, `gpu.rs:5837`) and a shared
  ring is live, `record` blits the entire canvas into the ring slot with a render pass:
  `blit_canvas_to` (`gpu.rs:5987-5994`, `6629-6663`). Two consequences:
  1. it is a **full-canvas fragment pass per published frame**, even on a frame with **zero damaged tiles**
     (`draw_damage_tiles` returns immediately when `tile.runs` is empty, `gpu.rs:6680-6682`) — so a still
     scene with the preview dock open pays 8.29 MB of fill per frame at 1080p (**497 MB/s at 60 fps**,
     1.99 GB/s at 4K), and the compose counter reads `1.00` for a frame that drew nothing
     (`gpu.rs:5808`);
  2. it begins with `LoadOp::Clear(BLACK)` (`gpu.rs:6654`) and then draws a 4-vertex full-screen quad over
     every pixel — **the clear is 100 % wasted fill**, doubling the blit's cost.
  The comment at `gpu.rs:5983-5986` justifies the render pass with "the shared texture is not a COPY_DST".
  That is **not true of this tree**: the ring's `wgpu::TextureDescriptor` sets `COPY_SRC | COPY_DST`
  (`shared.rs:442-445`) on a `D3D12_RESOURCE_FLAG_ALLOW_SIMULTANEOUS_ACCESS` resource (`shared.rs:396-397`).
- **Cost.** 1 pass + 16.6 MB of fill per frame (clear + blit) at 1080p, 66.4 MB at 4K. Arithmetic; the
  per-frame GPU time is unmeasured (the pass is inside the composite's timestamp window only when the tile
  path records one, and `blit_canvas_to` writes no timestamps).
- **Proof.** `render_bench static` (the row already shows `compose passes 1.00`, `3.91 % damage tiles`).
  A/B: `FERROUS_NO_DAMAGE=1` (full compose path, no blit) vs default — if the default is not cheaper, the
  blit is the reason. Then the same run after the fix. Counter to watch: `canvas copies` (incremented at
  `gpu.rs:5993`, printed in `pipe/frame`).
- **Fix (M).** Three separable pieces, cheapest first:
  (a) drop the clear (`LoadOp::Load` plus a full-screen quad — the quad already writes every pixel);
  (b) skip the blit entirely on a **0-tile** frame: the ring slot is only re-read by the consumer, and the
      previous publication already holds that exact picture, so re-publish the previous slot instead of
      copying (needs the ring's `publish()` to tolerate re-publishing a slot; `shared.rs:710-734`);
  (c) `copy_texture_to_texture(target → slot)` instead of the pass, which is legal now (`COPY_DST`), at the
      cost of moving the fill from `engtype_3D` to `engtype_Copy`.
- **Class.** (a) and (b) **no-increase**. (c) **needs-proof** — GPU-BUDGET §1/§3.5: a change that moves work
  to another engine must show every engine and VRAM flat or falling. Measure `engtype_3D` and `engtype_Copy`
  separately with `tools/gpu-probe.ps1`.
- **Must not break.** §7.6 (GPU preview stays on the GPU), §7.3 (the ring's fence hand-off — a copy leaves
  the slot's tracker at `COPY_DEST`; wgpu emits the barrier when the slot is next rendered into, but the
  hand-off comment at `gpu.rs:5983` explains why the authors avoided it, so this must be re-verified with
  `shared_canvas_matches_the_compositor_readback_and_the_known_pattern` `gpu.rs:10996` and
  `a_second_consumer_keeps_a_slot_held_until_it_signals_free` `:12288`), §7.10 (never copy a frame the cap
  would drop — the cap lives upstream of `record`, unaffected).

> **Status (2026-12-07): LANDED (the copy; the 0-tile skip deferred, see below).**
> `blit_canvas_to` now does `copy_texture_to_texture(canvas → slot)` and then an empty `LoadOp::Load` pass on
> the slot — the same tracker-restore idiom `record` already uses after copying *out of* a slot — so the slot
> is left in exactly the `RENDER_TARGET` state the old render-pass blit left it in. The clear is gone for
> **every** published frame (a copy never clears), including the 0-damage ones the audit listed. The now-dead
> `target_blit_bind` field is removed.
> - **Pixel identity, proven on a device:** `shared_canvas_matches_tile_composition` composes 10 tile-mode
>   frames with a live ring and reads each published slot back **through a second (D3D11) device**, comparing
>   every pixel with the CPU read-back — it passes with the copy. `shared_canvas_matches_the_compositor_readback_and_the_known_pattern`
>   (the full-compose path) passes too. Both are in `cargo test -p ferrous-render --lib`.
> - Arithmetic per published frame at 1080p: 3D fill **16.58 → 0 MB** (8.29 clear + 8.29 quad sample+write);
>   the copy engine carries 8.29 MB read + 8.29 MB write instead. At 60 publications/s that is **995 MB/s of
>   3D fill removed** (497 MB/s at a 30 fps ring); at 4K it is 3.98 GB/s removed (1.99 GB/s at 30 fps).
> - **GPU-BUDGET note:** this moves a full-frame copy from `engtype_3D` to `engtype_Copy`, which §1/§3.5 call
>   *needs-proof* — the owner's four-state `gpu-probe` A/B must show 3D falling by more than Copy rises (frame
>   time and VRAM flat). If it does not, the fallback is the one-line variant: keep the render-pass blit and
>   only change its `LoadOp::Clear` to `Load` (3D fill 16.58 → 8.29 MB/frame, no engine move at all).
> - **R2b — LANDED 2026-12-08.** The 0-damage publication skip is now implemented on a per-slot content
>   generation, not on "this frame drew nothing": see **§R2b** below. R2's own claim is unchanged — when a copy
>   happens it is still one exact `copy_texture_to_texture` of the whole canvas, and the clear is still gone.
> - Bench: the same `ring` scene as R1; watch `canvas copies/frame` (the publication rate, unchanged) and the
>   compose GPU ms / `gpu-probe` 3D %.

---

### R2b. The publication copy was unconditional; a still scene re-copied an unchanged picture every publication (MEDIUM)

- **What happened.** A tile-mode frame always copied the canvas into the rotating ring slot (§R2), so a scene
  that had not changed still paid one full-canvas copy per publication — 8.29 MB read + 8.29 MB written at
  1080p, 33.18 MB at 4K. On a static scene that is the whole cost of the publication path.
- **The invariant, stated first.** *A slot may skip its copy only if it already holds the exact bytes the
  current canvas would produce.* Everything else copies. There is no "0 damaged tiles" shortcut: a frame can
  draw nothing and still differ from what a slot holds (three slots rotate), and a frame can draw a little and
  differ everywhere the damage does not describe (a transition mix).
- **How the picture is versioned.** `GpuCompositor::canvas_generation` is bumped by **one** function,
  `canvas_changed()`, and nothing else writes it. The paths that call it are enumerated in
  `the_canvas_generation_bumps_for_every_path_that_changes_the_picture` (one step per path, each asserting
  exactly +1 or +0): the first frame (no history), a source change, a transform change, a filter-plan change, a
  sprite appearing/moving, a sprite blend change, a layer add/remove, a transition mix, a compose on a canvas a
  previous frame did not leave current (`canvas_fresh` false, e.g. after composing straight into a ring slot),
  and `reconfigure` (size/format). A frame whose layer and sprite keys all match leaves it alone. The
  comparison is exactly the predicate B3's tile plan and B4's prefix already trust (`PrefixLayerKey::matches`
  + `SpriteKey::matches`, and `cacheable` false for any plugin filter → every frame copies), so R2b is never
  weaker than the damage/prefix decisions that already gate the canvas.
- **The freshness map.** Each `TargetRing` keeps `content: [Option<SlotContent>; RING_SIZE]`, one entry per
  slot: `(generation, canvas size, format)` written when the slot is filled — by the copy, by a compose that
  draws straight into the slot, or by a transition mix drawn into it. A side render into the program ring
  (`compose_side`) **clears** the entry for the slot it publishes: that slot holds a side picture, not the
  canvas. A new ring starts empty (`None`), and `reconfigure` bumps the generation (a ring cannot survive it:
  it bails with a ring attached).
- **The predicate.** `may_skip_publication(held, now)` is a pure function: true only when the entry exists and
  `held == now` in generation, size and format. Test: `the_publication_skip_predicate_only_accepts_the_same_picture`
  (no entry, an older generation, a resize and a format change each copy; the same picture skips).
- **Counter.** `publication copies N, skipped M` in `pipe/frame` and the `GPU stats:` line
  (`PipelineCounters::publication_copies` / `publication_skips`; copies is also `canvas copies`, R2). A skip is
  only ever taken through `may_skip_publication`.
- **The property test that would catch a wrong map.** `a_publication_skips_only_when_the_slot_already_holds_the_picture`
  runs 30 frames of a tiling scene with a live program ring: a static background and logo, a box moved to
  random positions (random damage rectangles, sometimes broad enough to force a full compose), a cursor sprite
  that moves and flips its blend, layer add/remove, still/no-op frames, and every seventh frame a fade
  transition (a picture no damage rect describes). The incremental path is compared with a **forced full
  compose** of the same state (a second compositor with prefix and damage off) byte for byte, then **every**
  slot is read back through D3D11 after **every** publication: the slot that was just published must equal the
  current picture (exactly the check a stale skip fails) and every other slot must still hold the picture it
  was last given. The run asserts skips > 0 (so the skip path is exercised) and copies > 0, and prints its
  tally; the checked-in run reads `R2b property run: 30 publications, 20 copies, 7 skips` (the last six frames
  are a steady tail: three fill the slots, three skip). A companion,
  `a_side_render_into_the_program_ring_forbids_a_skip_into_its_slot`, fills the ring, publishes a side picture
  into the next slot, and proves the program copies — rather than skips — when the rotation reaches it.
- **Numbers.** Still scene, 1080p: the publication path goes from **1 copy per publication (8.29 MB read +
  8.29 MB written)** to **0 after each slot has been filled once** (three publications), and back to one copy
  per publication after any change. 4K: 33.18 MB instead of 8.29 MB per copy. Arithmetic; the copy was already
  on the copy engine after R2, so no 3D value moves either way.
- **Pixels.** Unchanged on every path that copies (the copy is the same exact texel copy). A skip reproduces the
  identical bytes by construction and is proven byte-for-byte by the property test.
- **What still copies.** Every frame whose picture differs from what the next slot holds, every first fill of
  every slot after a change, and every frame published into a slot a side render filled. A compositor without a
  ring never reaches this path.

---

### R13. Pipelining is structurally defeated: any second composition on the same compositor discards the in-flight frame and makes the next program frame re-prime (HIGH)

- **What happens.** `compose_into` starts with `discard_pending()` (`gpu.rs:4864`), which drains the pending
  slot with a **GPU wait** (`gpu.rs:4941-4946` → `drain` `6776-6785` → `wait_slot` `7025-7049`). It has to:
  there is one canvas texture (`gpu.rs:3434`), so a second `record` would overwrite the picture the in-flight
  read-back is still copying. And because the pending frame is gone, the next `compose_pipelined` finds
  `pending == None` and **primes**: two full `record`s for one picture (`gpu.rs:4931-4937`), then collects
  slot 0 synchronously.
- **When it fires.** Only where a second composition lands on the program compositor **while it is
  pipelining**: the multiview thumbnails (one `compose_nested` every 100 ms, `engine/lib.rs:6762` in the
  current tree) and the source projector (`shared.source_watch`, every 33 ms, `:6800`). Those keep
  `program_pipelined` true, so every one of their pictures used to cost the *next* program frame a re-prime.
  Three paths that look like they belong here do **not**: a studio pane on the CPU fallback, a Link with a
  `Scene` target, and a transition all set `program_pipelined` false (`engine/lib.rs:5342-5348`), so they never
  have a frame in flight to discard — they pay A4/B1's full-compose cost instead, which is a different
  finding. And the studio ring, filters A/B and the multiview sheet go through `compose_to_target(_serial)` →
  `compose_side`, a side render that never touches `pending`.
- **Cost.** Per affected frame: +1 full-canvas compose (3D), +1 submit, +1 submit-timeline wait on the render
  thread. The wait is the expensive half: it converts an 0-wait frame into one that blocks until the GPU has
  finished a whole frame (0.5-1.5 ms at 1080p, more at 4K — **estimate**; the field is `gpu wait avg` in the
  perf line, `engine/lib.rs:754-762`, sourced from `last_wait_ms`, `gpu.rs:6845-6855`). This is the same
  *shape* as AUDIT-ENCODE A4 but a different
  mechanism: A4 is "the aux compose costs one program compose"; R13 is "the aux compose also re-primes the
  pipeline, so it costs two".
- **Proof.** Unit level: `a_second_composition_keeps_the_pipeline_steady` (1 pass after the aux compose),
  `an_auxiliary_compose_leaves_the_pipelined_slot_and_frame_intact` (both publications read back through
  D3D11), `two_synchronous_compositions_in_a_row_drop_the_pending_frame` (the drain guard), and the ignored
  `a_second_composition_reprimed_the_pipeline_before_r13` (the pre-fix 2-pass evidence).
  Device level: **no bench row can trigger it today** — the `ring` row holds the Program ring with the CPU
  preview off (nothing else composes on that compositor), and the `multiview` row only sets the *grid*, whose
  sheet is a side render that never touches `pending`. The row needs one field; see §5 for the exact addition
  (`FERROUS_BENCH_RING_AUX` → `Engine::watch_source`, the source projector's 33 ms compose). Expected there:
  `compose passes/frame` **~2.00 → ~1.50** (1.00 program + 0.50 source view + 0.50 re-primes, vs 1.00 + 0.50)
  and `gpu wait avg` from ~30 waits/s to 0.
- **Fix (L, design).** Either (a) a **second canvas texture** (ping-pong) so `compose_into` can draw while a
  read-back is in flight, or (b) route auxiliary compositions to their own target (the direction P1-6 asks
  for: "separate renderer/target for aux compositions"). (a) is small in code and large in VRAM
  (+8.29 MB @1080p, +33.18 MB @4K); (b) is P1-6 and removes the cause. **Neither was needed**: (c) below
  landed instead.
- **Class.** (a) **needs-proof** — GPU-BUDGET §2: VRAM rises (the `vram_estimate` gauge already excludes the
  canvas, `gpu.rs:4127-4129`, so this must be *added* to that estimate or the budget row under-reports).
  It removes a wait and a duplicate compose, which is why it is worth the proof. (b) is already classified
  allowed for the aux half (P1-6's `no-increase` rows) and rejected for the nested-scene half. (c) is
  **no-increase**: no pass, no copy, no VRAM, one fewer submit and no wait.
- **Must not break.** §7.1 (render thread never blocks), §7.3 (fences, not sleeps), §7.4 (read back only what
  the frame needs — a second canvas must not silently double a read-back).

> **Status (2026-12-07): LANDED, option (c)** — `compose_into` keeps the frame in flight instead of draining
> it, and draws/collects into the read-back slot the pipeline is *not* holding.
>
> **What changed.**
> - `GpuCompositor::compose_into_sprites` no longer starts with `discard_pending()`. It picks
>   `(pending + 1) % slots.len()` (slot 0 when nothing is pending) for the record *and* the collect, so the
>   only thing the pipeline alternates — the read-back buffer pair — is never reused under the in-flight
>   frame. A new `pending_frame` (the `frames` value the pending frame was recorded at) keeps the frame for
>   **exactly one** composition: a second synchronous one in a row (the pipeline left for a while — a
>   transition's two pictures, a pane that stopped pipelining) drains it exactly as before, so a picture from
>   before that sequence can never be handed back afterwards.
> - `Renderer::compose_timed`'s non-pipelined branch no longer calls `g.discard_pending()`. It still clears
>   `self.in_flight`, so the frame handed back next is not memoised (the memo is a cache, not a correctness
>   path) — one missed memo entry, not a wrong picture.
> - **Ordering argument (why the canvas is safe).** A program frame's composition and its read-back copy
>   (`copy_texture_to_buffer(canvas → slot S)`) are recorded in **one** command encoder and submitted as one
>   queue submission. The auxiliary composition is recorded in a **later** encoder and submitted after it.
>   D3D12 executes submissions on a queue in submission order, so the program frame's whole submission —
>   including the copy out of the canvas — has completed before the auxiliary submission's first write to the
>   canvas. Slot S's mapped bytes are therefore the program picture even though the canvas has since been
>   overwritten. What the auxiliary composition must not reuse is the *slot* (its buffers are still mapped or
>   about to be collected), which is exactly what the new slot choice avoids. The ring texture is not involved
>   at all when the auxiliary compose runs (`shared_live` is cleared before those paths), so a consumer
>   holding a published ring slot cannot see the auxiliary picture.
> - **Pixels:** unchanged. Proven through a second (D3D11) device by the new
>   `an_auxiliary_compose_leaves_the_pipelined_slot_and_frame_intact`: a pipelined program frame is published,
>   an auxiliary composition of a different picture runs one frame later, and **both** published slots are read
>   back and compared byte for byte with their own pictures; the next pipelined call hands back the program
>   frame. (That test fails on the pre-fix code at `assert!(!current)` — the re-prime returns the *current*
>   picture — so it pins the behaviour, not just the smoke.)
> - **Tests:** `a_second_composition_keeps_the_pipeline_steady` (1 pass, not 2);
>   `two_synchronous_compositions_in_a_row_drop_the_pending_frame` (the drain guard);
>   `a_second_composition_reprimed_the_pipeline_before_r13` (`#[ignore]`d evidence of the old 2-pass
>   behaviour — run it with `--ignored` on a pre-fix build).
> - **Measurement:** **no bench row triggers this today** (see the Proof bullet: `multiview` is a side render
>   and the `ring` row has no second composer). The field to add is in §5 step 6 (`FERROUS_BENCH_RING_AUX` →
>   `Engine::watch_source`); expected there: `compose passes/frame` ~2.00 → ~1.50, `gpu wait avg` ~30 waits/s
>   → 0.
> - **Still open:** the aux compose still invalidates the program's B3/B4 state, so the next program frame
>   full-composes (A4's cost); option (a)/(b) would remove that, (c) only removes the re-prime.

> **MEASURED 2026-12-08 — the row exists now, and the "still open" half does not reproduce.**
> `FERROUS_BENCH_RING_AUX=1` attaches `Engine::watch_source(Some(id))` to a row (the source projector's
> 33 ms aux compose on the program compositor), so an aux composition lands between the program's frames.
> Dev profile, 6 s windows, RTX 4070 Ti SUPER.
>
> | `ring` @30, 60 Hz loop | aux off | aux on |
> |---|---|---|
> | `compose passes` / frame | 0.50 (0.50 draws) | **0.98** (0.98 draws) |
> | of which the aux's own | — | **+0.48** (30/s) |
> | the program's own composes | 0.50 (30/s) | **0.50 (30/s)** — unchanged |
> | `gpu wait avg` | 0.00 ms | **0.93 ms** (the aux's synchronous read-back) |
> | `work mean` | 1.29 ms | **7.89 ms** |
> | `gpu busy` | 1.20 ms/s | **21.01 ms/s** (compose 0.66 → 1.10, other 0.54 → 19.91) |
>
> | `static`, 60 Hz | aux off | aux on |
> |---|---|---|
> | `compose passes` / frame | 1.01 | 1.01 |
> | `layer draws` / frame | 9.15 | 13.03 (the aux's layers) |
> | `prefix hits` | 0.99 | **0.99** (the prefix still hits) |
> | `work mean` | 1.14 ms | 5.92 ms |
> | `gpu busy` | 17.54 ms/s | 17.52 ms/s |
>
> **How many program frames/s pay a full compose solely because of the aux compose: 0.** The program's
> own composes are unchanged (0.50/frame = its 30 fps ring rate on `ring`; 1.01 on `static`), the prefix
> still hits on `static`, and at the compositor level a steady program frame still draws nothing and the
> frame *after* an aux compose is **one** draw, not two, with byte-identical pixels
> (`an_aux_compose_costs_the_program_frame_one_compose_not_two`). The re-prime was (c)'s fix; the
> "invalidates B3/B4" half is not visible on this tree — the prefix is keyed by the *incoming* layers and
> re-copied into the canvas, and tile mode re-decides damage per frame, so an aux picture in the canvas
> does not cost the next program frame its cache.
>
> **What the aux compose does cost, and what (a)/(b) would buy.** It *is* a second full compose on the
> shared canvas: +0.48 composes/frame on `ring`, `work mean` ×5–6, and a 0.93 ms synchronous read-back
> wait every 33 ms. That is **A4**'s finding, not R13's. Removing it needs either (a) a second canvas
> (ping-pong, +8.29 MB @1080p / +33.18 MB @4K) so the aux draws elsewhere, or (b) an aux target/ring
> (P1-6's separate renderer). Both raise VRAM, which `GPU-BUDGET.md` classifies **needs-proof**, and (b)
> is a target design rather than a local change — so **R13's remaining item stays deferred, now with a
> number**: ~30 aux composes/s, one program read-back wait of 0.93 ms per aux frame, +0.48 composes/frame.
> **Parity:** the existing two-slot D3D11 test (`an_auxiliary_compose_leaves_the_pipelined_slot_and_frame_intact`)
> reads both published slots back and compares them byte for byte — the lagging consumer's slot is its own
> picture — and the new compositor test pins the program picture after an aux compose byte for byte.

>   (**R2b**, listed here as still deferred, landed 2026-12-08 — see §R2b; it is not a dependency of R13.)

---

### R3. Luma/matte transitions re-upload a canvas-sized mask **every frame**, and rebuild the map's cache key every frame (MEDIUM-HIGH)

- **What happens, two independent wastes on the same path:**
  1. `TransitionPass::set_mask` writes the whole mask with `queue.write_texture` whenever a mask is supplied
     (`gpu.rs:3138-3157`); the `mask_size` check (`:3132`) keys only on dimensions, so an *unchanged*
     canvas-sized luma map is re-uploaded on every transition frame. The engine asks for it every frame:
     `luma_map(wipe, image, cw, ch)` at `engine/lib.rs:5624-5629`.
  2. `luma_map` is cached (`transitions.rs:271-283`) but the lookup allocates a fresh
     `(String, Option<PathBuf>, w, h)` key — `wipe.to_string()` + `p.to_path_buf()` — and takes a global
     `Mutex` on **every call** (`transitions.rs:279-283`). On the render thread, per transition frame.
- **Cost.** 2.07 MB/frame of PCIe upload at 1080p (8.29 MB at 4K) — arithmetic; plus one heap allocation
  pair + a mutex lock per frame. The upload is inside the composite's submit, so it also delays the mix pass.
- **Proof.** `render_bench` has no transition row (`pipeline-budget` is explicitly flat because no budgeted
  scene uses a transition, `GPU-BUDGET.md:109`). Measure with the Qt shell + `FERROUS_PERF_LOG=1` during one
  luma wipe, or add a `luma` bench scene; the counter to add is a `mask uploads` byte counter in
  `set_mask` (there is `timestamp_resolves` as a model, `gpu.rs:6131`). `GPUView`/PIX shows the copy.
- **Fix (S).** Pass the map's identity (e.g. `Arc::as_ptr(&map) as u64` or the cached key's hash) into
  `set_mask` and skip the `write_texture` when it matches; build the `luma_map` key without allocating (hash
  `&str` + `Option<&Path>` directly, or intern the wipe name — the map set is tiny and static).
  The mix's per-frame bind group (`gpu.rs:5870-5905`) should be cached the same way, keyed by mask view.
- **Must not break.** §7.1 (no lock or allocation on the render thread's critical path), and the pixels must
  be identical (`luma_mix`, `transitions.rs:221`, and the mix shader `gpu.rs:2939-2961` must stay in step —
  there is a parity test `gpu_transition_fade_matches_the_cpu_blend` `gpu.rs:7801` and the luma path must get
  one before the upload is skipped for a *changed* map).
- **Class.** **no-increase** (removes an upload and two allocations; no pass changes).

> **Status (2026-12-08): LANDED.** Three pieces:
> - `transitions::luma_map_versioned(wipe, image, w, h)` returns `(Arc<Vec<u8>>, version)`; the version is
>   process-unique (a global counter, never reused) and assigned when the map is built. `luma_map()` stays as a
>   wrapper for the CPU blend and tests.
> - The cache is a `Vec<MapEntry>` (≤16) compared against **borrowed** keys — no `String`/`PathBuf` per
>   lookup, one mutex, a linear scan — and the entry carries the version, so a per-frame lookup costs no
>   allocation.
> - The mask parameter is `(width, height, id, bytes)`: `TransitionPass::set_mask` uploads only when
>   `(w, h, id)` differs from the last upload, and **id 0 means "upload every frame"** (a matte video, whose
>   mask is rebuilt per frame and has no stable identity). The engine's Luma arm passes the map's version; the
>   Matte arm passes 0.
> - **Before/after:** one luma wipe at 1080p60 uploaded the map **60×/s** (2.07 MB each → ~124 MB/s of PCIe);
>   now **once** per wipe (~2.07 MB) — **~122 MB saved per second of transition**, 489 MB/s at 4K. Steady-state
>   cost at rest: 0 uploads, 0 allocations for the lookup.
> - **Counter:** `mask uploads` in the `pipe/frame` line and the `GPU::stats` line
>   (`PipelineCounters::mask_uploads`). Test: `a_transition_mask_is_uploaded_once_per_version` — 1 upload, then
>   0 for the same version, 1 for a new one, and 2 for two id-0 frames.
> - **Pixels:** unchanged — the same bytes are uploaded, just not again. `gpu_transition_fade_matches_the_cpu_blend`
>   still passes; the upload skip touches no shader or texture format.
> - Measure: run a luma wipe with `FERROUS_PERF_LOG=1`; `mask uploads` over a 1 s interval reads ~1 (it used
>   to read ~60). No bench row (no budgeted scene plays a transition).

> **Measured 2026-12-08 (dev profile, `render_bench -- 10 gpu luma`, 1080p, 60 Hz loop, RTX 4070 Ti
> SUPER).** The row is new: the `light` layout on air plus a second, shifted copy of it, a 400 ms luma
> wipe, and the program scene flipped every 200 ms (a transition only starts on a programme change),
> so the measured window is ~all transition frames. `light` is the no-transition baseline.
>
> | | before (Luma arm forced to id 0) | after |
> |---|---|---|
> | `mask uploads` / frame | **1.000** (605 of 605) | **0.000** (1 per run) |
> | `compose passes` / frame | 3.00 | 3.00 |
> | `gpu busy` | 38.10–38.67 ms/s (compose 0.88–0.89) | 37.27–39.33 ms/s (compose 0.78–0.81) |
> | `work mean` | 7.49 ms | 6.70–8.39 ms |
>
> The upload count is the hard number: **124 MB/s of `write_texture` removed** at 1080p60 during a wipe
> (2.07 MB × 60; 489 MB/s at 4K). `gpu busy` total overlaps run to run (the GPU timestamp does not
> bracket a queue copy); the `compose` term is ~0.08–0.10 ms/s lower. `light` for comparison: 1.00
> compose pass, `mask uploads 0`, 18.4–18.7 ms/s. VRAM is unchanged: the mask texture was already
> canvas-sized and kept for the compositor's life; only its bytes stopped being rewritten. Because
> the map is cached by `(wipe, image, size)`, its version is stable **across** transitions too, so one
> run of ten wipes uploads it once, not ten times.
>
> **The key, then and now.** Before: `luma_map` allocated a `(wipe.to_string(), Option<PathBuf>, w, h)`
> and took a global mutex on every call. Now: `luma_map_versioned` compares **borrowed** keys
> `(&str, Option<&Path>, (u32, u32))` against a ≤16-entry `Vec` under one mutex, no allocation, and
> the entry carries a process-unique version (never reused) that the engine passes to the pass as
> `(w, h, version)`; the pass uploads only when `(w, h, version)` differs from the last upload.
> **The matte keeps uploading every frame, by design:** its mask is `split_matte` of the stinger
> video, rebuilt per frame with no stable identity, so the engine passes id 0.
>
> **Pixel parity, byte for byte** (`skipping_a_mask_upload_leaves_every_transition_frame_identical`):
> two compositors, eight progress steps, a luma wipe and a matte; the old policy (id 0 → upload every
> frame) and the new one (stable version → one upload) produce **identical `data` on every frame**, and
> the counters read 8 vs 1 uploads. No transition shape differs.


---

### R4. GPU filter passes still allocate a storage buffer **and** a bind group per group per frame (MEDIUM)

- **What happens.** In `Fx::run`, for every pass group of every filtered layer, per frame:
  `create_buffer_init` for the fused parameters (`gpufx.rs:579-583`) and `create_bind_group`
  (`gpufx.rs:584-605`), plus `groups()` allocating `Vec<Vec<&GpuFilter>>` (`:499-543`, called at `:557`) and
  `params: Vec<Params>` (`:561`). The fusion pass (P1-3) removed the *passes* but left this: the brief itself
  records it as deferred ("Deferred: the persistent dynamic-offset UBO/bind-group cache", §5 P1-3 result).
- **Cost.** 784 B (`FusedParams` = 16 + 8×96, `gpufx.rs:131-147`) per group, but the driver cost is the
  create, not the bytes: 2 driver objects per group per frame. The `filters` bench row is one layer with one
  fused chain, so it shows ~1; a real scene with three filtered sources × two groups is 6 buffer + 6 bind
  group creates per frame. **Unmeasured** — needs an allocation/driver-call counter or PIX.
- **Proof.** `render_bench filters` (`work mean 0.79 ms`, measured) with PIX object-creation counts, or add a
  counter to `Fx::run` (buffer/bind-group creates per frame) and print it in the GPU stats line
  (`gpu.rs:5424`). Acceptance: creates/frame → 0 at steady state, `filters` work mean unchanged or lower,
  the byte-identical parity test `fused_filter_chain_is_byte_identical_to_per_pass` (`gpu.rs:8774`) still
  green.
- **Fix (S-M).** One persistent storage buffer with a dynamic offset per group slot (the composite pass
  already does exactly this for layer params: `params_buffer` `gpu.rs:2254`, `ubo_slots` `:5272-5276`,
  `staged` `:5278`), and a `HashMap<(view-id, lut-id, mask-version), BindGroup>` on `Fx`. Reuse the
  `groups`/`params` scratch vectors across frames.
- **Must not break.** P1-3's byte-identical contract; GPU-BUDGET **no-increase** (no pass change, fewer
  allocations).

> **Status (2026-12-08): LANDED.** `Fx` now owns one **shared parameter buffer** (slots of
> `size_of::<FusedParams>()` aligned to `min_storage_buffer_offset_alignment`, i.e. 784 → 1024 bytes),
> grown on demand and bound through a **dynamic offset** per group; the bind group binds one slot's worth of
> bytes (`NonZeroU64` size — binding the whole buffer forbids any offset, which the first test run caught as a
> wgpu validation error). Bind groups are cached by the **textures** they bind — `(source view, LUT view, mask
> view)` — because the parameters are behind the offset, so a changed parameter keeps its bind group.
> `fx.begin_frame` resets the slot counter; `fx.finish_frame` sends the frame's parameters **once and only if
> the bytes changed**, drops bind groups for textures the frame did not use, and hands the per-frame counts to
> the compositor.
>
> - **Before/after, per filtered group per frame:** 1 `create_buffer_init` + 1 `create_bind_group` → **0 and
>   0** at steady state (and **0 queue writes** when no parameter changed). Changing one group's parameter:
>   **0 creates, 1 write** — the audit expected "one buffer created"; rewriting the existing 1024-byte slot is
>   strictly cheaper, so the counter to watch is `filter_param_writes`.
> - **Counters:** `filter resources N buffers / M binds / K writes` in `pipe/frame` and the `GPU::stats` line
>   (`PipelineCounters::{filter_buffers_created, filter_bind_groups_created, filter_param_writes}`).
> - **Test:** `filter_resources_are_cached_and_written_only_when_a_parameter_changes` — first frame 1 buffer /
>   1 bind / 1 write; a steady frame 0/0/0; one changed parameter 0/0/1. And
>   `a_frame_with_more_filter_groups_than_the_buffer_holds_is_correct` — 9 filtered layers grow the buffer
>   mid-frame; the earlier passes bind the *old* buffer, so their staged parameters are sent to it before the
>   switch, and the frame is byte-identical to the next one (which reads the grown buffer).
> - **Pixels:** unchanged — `fused_filter_chain_is_byte_identical_to_per_pass` (which compares the fused path
>   against the per-pass reference byte for byte, now entirely through the shared buffer) and every
>   `gpu_*_matches_cpu` filter test pass.
> - **Known ceiling, by design:** a bind group holds the source *view*, so a **live** filtered source still
>   creates one bind group per frame (the view changes with every uploaded frame) — exactly like the composite
>   pass's `layer_binds`. A steady (static) source is 0. The `filters` bench scene animates its filtered box, so
>   it should read `buffers 1, binds ≈ frames, writes 0` over a run; the 0-bind proof is the unit test's static
>   frame.
> - Measure: `render_bench -- 10 gpu filters` and read the `filter resources` field.

> **Measured 2026-12-08 (dev profile, `render_bench -- 10 gpu filters`, 1280×720 composition, 60 Hz,
> RTX 4070 Ti SUPER).** A/B: the landed code vs a temporary build that allocates a fresh parameter
> buffer and clears the bind-group cache every frame (the shape R4 removed; reverted, no marker left).
>
> | per frame | before | after |
> |---|---|---|
> | `filter buffers` created | **1.00** | **0.00** (1 per run, the one-time buffer) |
> | `filter binds` created | 1.00 | **1.00** — the live source's view changes every frame (the documented ceiling) |
> | `filter writes` | **1.00** | **0.00** |
> | `work mean` | 1.54 ms | 1.34–1.45 ms |
> | `gpu busy` | 17.46–17.59 ms/s (compose 0.41) | 17.48–17.76 ms/s (compose 0.41–0.42) |
>
> So per filtered group per frame the two driver objects and the parameter write are gone; the bind
> group stays at one per frame only because a live filtered source hands the pass a new texture view
> each frame (a static source is 0, which `filter_resources_are_cached_and_written_only_when_a_parameter_changes`
> proves). **Negative result, stated plainly:** `gpu busy` does not move — an allocation is a driver
> call, not a pass — so the win is on the render thread's CPU time (≈0.1–0.2 ms per frame on this row
> and modest), not on the GPU. The counters are the proof that the steady state is 0 creates.


---

### R5. A static-prefix (B4) rebuild allocates a **new canvas-sized texture** every time it builds (MEDIUM)

- **What happens.** `build_prefix` creates a texture, a view, a bind group and a command encoder per build
  (`gpu.rs:5645-5668`) and replaces the cache wholesale (`:5698-5704`). A build happens whenever the bottom
  run was identical to the previous frame (`prefix_plan` `gpu.rs:5614-5622`), i.e. **every time the bottom
  layers stop matching and start matching again** — a slideshow/rotating image under static overlays, an A/B
  scene flip, a paused media source below a static logo, a `force_next_draw` after a rebuild.
- **Cost.** 8.29 MB allocated + freed per build at 1080p (33.18 MB at 4K), plus a bind group and a full-canvas
  pass (the pass is the amortised cost of the cache and is fine; the *allocation churn* is not). A texture
  create under a busy allocator can stall the render thread — **unmeasured**, needs a per-frame count.
- **Proof.** `FERROUS_NO_STATIC_PREFIX=1` vs default on a scene whose bottom layer alternates; the counter
  `prefix builds` already exists (`gpu.rs:5705`, printed in the GPU stats line as part of `pipe`). Watch the
  `prefix` gauge in `pipe/frame` (`RESULTS-PERF-BATCH.md:14` shows `prefix 1.00` for `static`): if it stays
  at 1.00 but builds increment every other frame, the cache is thrashing.
- **Fix (S).** Keep the prefix texture and re-render into it when `size` is unchanged; rebuild the bind group
  only when the view is new. (The cache already carries `_texture`, it is just dropped with the struct.)
- **Must not break.** B4's exact parity (`static_prefix_hit_matches_full_compose_and_cuts_layer_draws`,
  `gpu.rs:9214`); §7.5. GPU-BUDGET **no-increase** (removes allocations; the pass count is unchanged).

> **Status (2026-12-08): LANDED.** The texture moved out of `PrefixCache` into a `PrefixTarget` field that
> survives the metadata being dropped, so `build_prefix` re-renders into the texture a previous build used
> when the canvas size matches; only the first build and the first build after `reconfigure` (which drops the
> target) allocate one. The cached layer-key vector is also taken from the previous cache and reused (a rebuild
> happens on every layer change, so that Vec was a per-frame allocation in the toggling case).
> - **Counter:** `prefix reallocations` in `pipe/frame` (`prefix … builds N (M reallocations)`).
> - **Test:** `a_prefix_rebuild_reuses_its_texture_and_a_resize_reallocates_once` — a 3/4-layer alternation
>   rebuilds the prefix every other frame with **0 reallocations** after the first, and `reconfigure` to a new
>   canvas reallocates **exactly once**.
> - **Pixels:** unchanged — the prefix is cleared and redrawn exactly as before;
>   `static_prefix_hit_matches_full_compose_and_cuts_layer_draws` and the damage/prefix parity tests pass.
> - **Before/after:** a scene that rebuilds its prefix every frame allocated and freed 8.29 MB per frame at
>   1080p (33.18 MB at 4K); now 0 MB/frame after the first build. Measured with `render_bench -- 10 gpu static`
>   (no rebuild there) or a scene whose bottom run toggles; the counter is the direct evidence.

> **Measured 2026-12-08 (dev profile, `render_bench -- 10 gpu prefix`, 60 Hz; RTX 4070 Ti SUPER).** The
> row is new: the `static` layout with its **bottom layer hidden/shown every frame**, so the prefix
> plan changes every frame — the worst case the churn was paid at. A/B: the landed code vs a temporary
> build with the reuse check disabled (a texture per build; reverted).
>
> | over a 10 s run | before | after |
> |---|---|---|
> | `prefix builds` | 16 | 14 |
> | `prefix reallocations` | **16** (one per build) | **1** (the first build only) |
> | allocation per build | **3.5 MB** at this row's 1280×720 (8.29 MB at 1080p, 33.18 MB at 4K) | 0 |
> | cache VRAM | 3.5 MB (the old texture is freed with the struct) | 3.5 MB, flat |
> | `work mean` | 1.43 ms | 1.37 ms |
> | `gpu busy` | 17.73–17.82 ms/s (compose 0.47–0.64) | 17.90–18.09 ms/s (compose 0.49–0.69) |
>
> The allocation *churn* is what was removed, not a leak: the 3.5 MB texture was freed on every
> rebuild, so VRAM was flat before too. `gpu busy` and `work mean` are unchanged within run noise —
> the allocation is an allocator/driver call (the "negative result with numbers" pattern again); the
> counter is the evidence. **The old texture's lifetime** was the `PrefixCache` struct: every rebuild
> replaced the cache wholesale (R5's audit text), so it lived one build; it now lives in
> `PrefixTarget`, across builds, until `reconfigure` changes the canvas.
>
> **Pixel parity, byte for byte:** `a_prefix_rebuild_reuses_its_texture_and_a_resize_reallocates_once`
> now also composes **8 alternating rebuild frames** on the caching compositor and the same layers on a
> second compositor with the prefix and damage caches off; every frame's `data` is identical, and
> `vram_cache_bytes` is the same after every rebuild (the resize still reallocates exactly once).


---

### R6. `PreviewPass::new` recompiles a **size-independent** shader and pipeline on every preview-size change (MEDIUM)

- **What happens.** `record` rebuilds the whole preview pass when `(p.w, p.h)` differs (`gpu.rs:6074-6080`,
  `6088-6096`). `PreviewPass::new` creates a texture, **a shader module, a bind group layout, a pipeline
  layout, a render pipeline**, a sampler and a bind group (`gpu.rs:7095-7204`). Nothing in that pipeline
  depends on `w`/`h` — the size only lives in the texture and the copy row.
- **When it fires.** Any preview width change: an egui dock resize (the width is rounded to 64 px, `app.rs:5942-5944`,
  so a drag is 1 compile per 64 px step), a vertical-detail change (`app.rs:5970-5977`), and every
  `reconfigure` (`gpu.rs:4352` drops the pass). The Qt shell always requests 1280 px (`sharedpreviewcontroller.cpp:263`
  with the default in `enginebridge.h:532`), so the Qt path is not exposed today.
- **Cost.** One D3D12 pipeline compile per step — the S3 class of cost the startup budget already tracks
  (`GPU-BUDGET.md:54`, "pipeline cache: removes repeated shader/PSO compilation"). Magnitude **unmeasured**;
  a compile is typically 0.1-3 ms. Also a new read-back map buffer per size (`gpu.rs:6101-6110`).
- **Proof.** `FERROUS_PERF_LOG=1` + a dock drag in the egui shell; look for `work max` spikes and a
  `preview_generation` bump per step (printed in the GPU stats line, `gpu.rs:5432`). Acceptance: one compile
  per compositor, not one per width.
- **Fix (S).** Split `PreviewPass` into a size-independent half (module/pipeline/sampler) and a size-dependent
  half (texture/view/bind group/map buffer). Keep the pipeline across sizes.
- **Must not break.** §7.6 (the preview stays on the GPU; the same `Rgba8Unorm` texture and the same
  `PreviewPass::draw` are used), and the preview must remain byte-identical for a given size (no test covers
  the resize; add one on `has_preview_width`, `gpu.rs:1017`).

> **Status (2026-12-08): LANDED.** `PreviewPipeline` (bind-group layout, sampler, render pipeline, target
> format) is built once per compositor and cached on it; `PreviewPass` keeps only the per-size texture, view
> and bind group. `ensure_preview_pass(pw, ph)` replaces the two inline rebuilds, and `reconfigure` keeps the
> pipeline (it drops only the pass) — so a resize re-compiles nothing.
> - **Counters:** `preview pipelines N, preview targets M` in `pipe/frame`
>   (`PipelineCounters::{preview_pipelines_created, preview_targets_created}`).
> - **Test:** `a_resized_preview_reuses_its_pipeline` — 320 → 240 → 160 at a 320×240 canvas:
>   **1 pipeline**, 3 targets.
> - **Pixels:** unchanged — the same shader, layout and sampler; the texture/view/bind group are created from
>   the same fields. The preview parity tests (`the_filter_ab_side_render_is_byte_identical_…`,
>   `shared_canvas_*`) pass.
> - **Before/after:** one D3D12 pipeline compile (0.1–3 ms, unmeasured here) per preview width step and per
>   `reconfigure`; now one per compositor. Measure with the egui dock drag + `FERROUS_PERF_LOG=1` (`work max`)
>   or by reading `preview pipelines 1` over a run.

> **IMPLEMENTED EARLIER, MEASURED NOW (2026-12-08).** The key is the target **format**
> (`Rgba8Unorm`) — the pipeline depends on the shader, the bindings and the format, nothing else, and
> the compositor has one device and one preview format — so `PreviewPipeline` is built once per
> compositor and `ensure_preview_pass` only replaces the texture/view/bind group.
> - **Pipelines across N size changes (measured, `a_preview_resize_reuses_its_pipeline`):**
>   320 → 240 → 160 at a 320×240 canvas compiles **1** pipeline and allocates **3** targets.
> - **What a size change costs now vs then** (`a_preview_resize_reuses_the_pipeline_and_draws_the_same_pixels`):
>   `ensure_preview_pass` — a texture + a bind group — **0.072 ms**, against **0.344 ms** per
>   `PreviewPipeline::new` (shader module + two layouts + the render pipeline, whose driver PSO compile
>   is inside it) on this box. So a dock resize step no longer pays ~0.27 ms of pipeline work, and the
>   user-facing stutter it caused goes with it; the resize itself is a texture allocation.
> - **Parity:** the resized pass (320 → 240) reads back **byte-identical** to a fresh compositor's pass
>   at 240, and the resize compiles nothing (`preview_pipelines_created 0`).

---

### R7. `apply_settings` tears down the render thread **and the device** for any video-settings change, when an in-place path exists (MEDIUM)

- **What happens.** Any `settings.video != self.settings.video` (or an audio-device change) stops the render
  loop, joins the thread and spawns a new one (`engine/lib.rs:2386-2411`); `render_loop` then constructs a new
  `Renderer` (`:4615-4619`), i.e. a new wgpu instance/adapter/device, new rings, new PSOs, an empty source
  cache and no NVENC sessions. Meanwhile the compositor already supports in-place updates for exactly the
  things a video-settings change usually changes: `reconfigure` for the canvas (`gpu.rs:4276`),
  `set_nv12_size` (`:960`), `set_nv12_filter` (`:977`), `set_preview_width` (`:995`), and the loop itself
  already calls `set_canvas_size` per frame for P0-6 (`engine/lib.rs:5344-5375`) and per encoder attach
  (`:4908-4912`). `fps` is a local (`:4613`), used only for `period`, `divisor` and `frame_no` arithmetic.
- **Cost.** A full device rebuild: PSO compiles, ring/VRAM churn, all source textures dropped and re-uploaded,
  all encoder sessions gone (outputs refuse to change settings while live, `:2390`). Cold-start-shaped, so
  **tens to hundreds of ms** — unmeasured; the rebuild path already instruments itself (`RebuildPhases`,
  `engine/lib.rs:6910-6953`), so the number is one log line away.
- **Proof.** `FERROUS_PERF_LOG=1` is not enough (the loop restarts). Use the rebuild trace
  (`rebuild_trace`/`RebuildPhases`, `:6900-6953`) and time `apply_settings` around
  `Engine::apply_settings`, or compare `device_health`/`gpu_epoch` before and after changing only fps in the
  Qt Video settings: `gpu_epoch` bumping means the device was rebuilt. Acceptance: changing fps or the base
  size leaves `gpu_epoch` alone; changing GPU↔CPU or the adapter still rebuilds.
- **Fix (M-L).** Diff `Settings::video` and apply the neutral fields in place: base size → `set_canvas_size`
  (the ring must be off or re-created, `gpu.rs:4288-4290` already refuses), fps → a loop variable, vertical
  size → `reconfigure` on the vertical renderer, output scale filter → `set_nv12_filter`. Restart only for
  `renderer` mode, `gpu_priority`, and adapter-level changes.
- **Must not break.** §7.7 (same-LUID encoder device — a rebuild is *how* that is currently guaranteed; the
  in-place path must not move an attached encoder under a resize, which `reconfigure` already refuses),
  §7.8 (CPU fallback), and the startup budget's S-class expectations.
- **Class.** **no-increase** (removes GPU/VRAM churn and compiles; it adds no pass). Note it also removes a
  *user-visible* stall, which is why it is ranked above pure micro-allocations.

> **Status (2026-12-08): LANDED, both halves — device reuse first, then the loop-restart follow-up
> (§R7f below).**
>
> **Triage (`video_change_path`, engine/lib.rs):**
>
> | path | fields |
> |---|---|
> | **rebuild** (new device) | `renderer` (GPU↔CPU backend), `gpu_preview` (the compositor's own device vs the window's — the field is documented "takes effect on restart", and reusing the old device would silently keep the old owner) |
> | **reconfigure** (same device) | `base_width`, `base_height`, `output_width`, `output_height`, `fps`, `vertical`, `conversion`, `zero_copy_encoding`, `gpu_priority`, `gpu_link_frames` (an audio-device-only change is *not* in this group: it restarts the loop and the audio engine) |
> | **same** | nothing changed: no restart |
>
> Filters, scenes, layers and sources are not settings at all — they go through `set_scenes`, which never
> restarted the render thread, so "changing a filter rebuilds the device" (the audit's phrasing) was wrong
> and is corrected here.
>
> **What the cheap path does (the first R7 landing; superseded by §R7f for the loop half).** The render
> thread was still re-spawned (the loop owned `VideoSettings` by value), but the exiting loop publishes
> `Renderer::device_handoff()` — adapter, device, queue and the
> device's process-unique **serial** — into `Shared::render_handoff`, and `spawn_render` hands it to
> `Renderer::new_with_handoff`, which calls `GpuCompositor::from_handoff` instead of `request_adapter` +
> `request_device`. A `rebuild` change clears the slot first (`apply_settings`), and a compositor on the
> window's device, on the CPU backend, or on a lost device offers `None` (a dead device is never handed on).
> Everything sized for the canvas (target, slots, rings, caches, PSOs) is still created fresh — the reference
> in the audit to `wgpu`'s surface `configure`/`reconfigure` does not apply here: ferrous-render renders to
> textures, there is no wgpu surface to reconfigure — so what is saved is the device, adapter and driver
> negotiation, which is the expensive part of the re-init.
>
> **Proof.** `a_reinitialised_renderer_keeps_its_device_and_a_fresh_start_does_not` (render/lib.rs tests):
> `Renderer::new` → serial S; `device_handoff()` → `new_with_handoff(96×64)` → **same serial S**, composes
> pixels at the new size; a fresh `Renderer::new` → **a different serial**. On a real device.
> `settings_change_tests` (engine) pins the field table: every `reconfigure` field alone, both `rebuild`
> fields, and `Same`.
> **Log evidence (app run):** `render thread on device serial N`, `render thread stopped on device serial N
> (device handed to the next loop)`, `GPU compositor re-initialised on its device (serial N)` — the same N
> across a canvas-size or fps change; two different serials only for a renderer/`gpu_preview` change.
> **Before/after:** before, every video change ran `request_adapter` + `request_device` again (a second
> `GPU compositor on <adapter>` line in the log); now that line appears once per process for the reconfigure
> fields.
> **Not measured here (owner):** the wall-clock hitch, because it needs the app; the same log lines plus the
> interval between them give it.

> **R7f — the loop-restart follow-up. Status (2026-12-08): LANDED.**
>
> The device survived a `Reconfigure` change after R7, but the loop was still re-spawned, so everything
> derived from `VideoSettings` was rebuilt: the compositor (canvas, rings, caches, PSOs), the vertical
> renderer, the compositor probe, the source cache (every capture re-opened, every texture re-uploaded),
> the encoder attachments and any transition/preview state. That rebuild — not the device — was the hitch.
>
> **Why the restart was needed, and what removed it.** `render_loop(shared, audio, video: VideoSettings,
> ffmpeg, handoff)` owned the settings **by value**: the loop read them at construction (fps/period,
> `base_width/height`, `vertical`, `renderer`, `gpu_priority`, `probe_compositor`, `SourceEnv { fps }`) and
> again per frame, so `apply_settings` had no channel into a running loop and its only lever was stop + spawn.
>
> **Ownership (landed).** `Shared` now holds `video: Mutex<Arc<VideoSettings>>` + `video_generation:
> AtomicU64`. The pointer is replaced (never mutated), so a frame costs one `Arc` clone — the pattern
> `scenes` already uses. `publish_video` stores the pointer and bumps the generation **under the slot lock**,
> and `read_video` clones the pointer then reads the generation **under the same lock**, so a reader can
> apply a change twice (the diff is empty) but can never see generation *g* beside a picture older than *g*.
> `spawn_render` seeds the slot (a new loop starts with the latest snapshot applied), `render_loop` lost its
> `video` parameter and keeps a local `Arc` + generation, and `apply_settings`'s `Reconfigure` arm publishes
> the new snapshot instead of calling stop/join/`spawn_render`. `renderer` (GPU↔CPU) and `gpu_preview` keep
> the restart path — they change the device or its owner — and an audio-device change still restarts (the
> loop owns the mixer it was handed). `video_apply(change, audio_changed, in_place)` is the pure decision;
> `FERROUS_NO_LOOP_RESTART=0` restores the old restart for the A/B arm (default on = the new behaviour).
>
> **The diff, applied once at the next frame boundary (`video_actions` → `VideoTarget::apply`):**
>
> | `VideoSettings` change | action in the running loop |
> |---|---|
> | `fps` | `period` recomputed, `next` reset to now so the new cadence starts at once, `SourceEnv.fps` updated (a capture started later runs at the new rate; a running one is not re-opened). An attached in-process encoder keeps its session: its PTS is the loop's frame number (`set_encode_pts`), so the stream's timing follows the new clock without an IDR or a re-init. |
> | `base_width`/`base_height` | `Renderer::set_base_size` (new): reconfigures the canvas in place on the same device, re-authoring transforms at the new base; **defers** (nothing applied, retried next frame) while a shared ring or an in-process encoder owns surfaces at the old size, which is `GpuCompositor::reconfigure`'s existing refusal; a released canvas (R14) only records the size instead of allocating one for a frame |
> | `vertical` | rebuild that renderer only, at the even-rounded size; the vertical ring dies with it (publication lease ended first) and is re-made next frame; deferred while an in-process encoder is attached to the vertical canvas |
> | `gpu_priority` | raised once when it turns on (there is no call that lowers it) |
> | `gpu_link_frames` | re-evaluated once with `ferrous_link::set_gpu_frames` (the same rule `probe_compositor` applies at start) |
> | `output_width`/`output_height`, `conversion`, `zero_copy_encoding` | **no action**: they are not loop state. A started output carries the size it was opened with (`Output::frame_size`) and the per-frame NV12 plan reads that; a live output is never resized under itself, and the next start reads the new settings. |
> | `renderer`, `gpu_preview` | restart (new device/owner), unchanged |
>
> **Deferral is all-or-nothing.** `step_video` calls the applier with `(applied, wanted)` and commits the
> new `Arc` + generation only when the whole diff succeeded; a refusal returns `Err` before any other step,
> so a live ring/encoder never sees a half-moved loop. The deferral is logged once per generation (not per
> frame) and retried every frame; when the ring/encoder goes, the same generation applies.
> A canvas change clears the pictures and P0-6 grace that belonged to the old surface (`program_last`,
> `preview_src`, `studio_src`, `last_cpu_frame`, `pending_compose`, the multiview sheet); a vertical rebuild
> clears `vertical_last` (the ring-only reuse does not size-check it), `vpreview_src`, `last_vcpu_frame` and
> the vertical ring's `applied_shared` entry.
>
> **Link senders are not re-synced by an in-place video change.** `sync_links` stops and re-starts every
> sender, so calling it on an fps tweak would throw away a live in-process encoder session. It still runs
> when the link settings themselves change and after a restart.
>
> **Tests.**
> - `the_video_diff_names_exactly_the_steps_to_take` — fps only, size only, both, neither; the vertical's
>   even rounding (1921 → 1920 is not a change); `output_*`/`conversion`/`zero_copy` produce no step;
>   priority only when it turns on; `gpu_link_frames`.
> - `a_generation_bump_is_applied_once` — publish into a slot, read/diff five times: **1** diff, **1** apply,
>   the applied snapshot is the published one.
> - `a_refused_canvas_resize_defers_and_is_retried` — the applier refuses (the ring's exact error): the
>   generation and the applied snapshot stay, then the *same* generation applies when the applier succeeds.
> - `a_renderer_or_gpu_preview_change_still_restarts` — both `Rebuild` fields force `VideoApply::Restart`;
>   a `Reconfigure` change is `InPlace` by default and `Restart` with the A/B switch off; audio still restarts.
> - `a_base_size_change_moves_in_place_and_a_ring_defers_it` (ferrous-render, real device) — base 64×48 →
>   96×64 in place (same device serial, pixels at the new size), then with a Program ring attached the
>   resize is refused, the base and canvas stay and the serial is unchanged: the loop's deferral, proven at
>   the compositor.
>
> **Measurement owed (needs the app and the owner's desktop).** Start with `FERROUS_PERF_LOG=1`, a 1080p60
> stream with a live capture, and change fps 60→30 and then the canvas 1080p→1440p from the Video dock:
> - the log must show `video settings applied in place (no thread restart)` and **no** `render thread
>   stopped on device serial N` line (today the latter always appears), and no second `GPU compositor
>   on <adapter>` line;
> - read the `frame` line's interval and `work max` across the change: after, it must stay ≤ one frame at
>   the new rate; today there is a join + full rebuild gap.
> - A/B: `FERROUS_NO_LOOP_RESTART=0` runs the same scenario on the old path (restart, device reused) — the
>   two runs are the before/after numbers. Also watch `gpu_epoch` in the status: it must not move for
>   either change.
>
> The exact run (one arm at a time; nothing here needs anything beyond the built app):
>
> ```powershell
> $env:FERROUS_PERF_LOG = "1"          # a "perf: … work avg / max" line every 5 s
> # A/B arm: $env:FERROUS_NO_LOOP_RESTART = "0"
> .\ui-qt\build\ferrous_qt.exe         # 1080p60 stream + a live capture;
>                                      # Video dock: fps 60 -> 30, then canvas 1080p -> 1440p
> # after the change, from another shell:
> Select-String -Path "$env:LOCALAPPDATA\Ferrous\logs\*.log" -Pattern `
>   "applied in place|video change deferred|render thread stopped on device serial|GPU compositor reinitialised|perf:"
> ```
>
> Pass: one "applied in place" per change, no "render thread stopped" line, and the `perf:` lines around
> the change keep `work avg`/`max` inside one frame at the new rate. Fail: a stopped/reinitialised pair, or
> a multi-frame hole in the `perf:` cadence.
>
> The bench rows cannot trigger a settings change, so this is an app measurement, not a `render_bench` one.

> **Defect found and fixed 2026-12-08: a canvas/mode toggle created a second device.** The vertical
> canvas's renderer was built with `Renderer::new` (`vertical_renderer`), i.e. a second
> wgpu/D3D12 device with its own driver init and full pipeline set, on **every** output-mode toggle
> (Landscape ↔ Both ↔ Vertical) and at every loop start with a vertical canvas. On the owner's
> machine that measured **~60 % GPU for ~6 s per toggle**, decaying, memory flat — a second device at
> the peak, then its teardown.
>
> **Fix (one device for both canvases).** `GpuCompositor::new_sharing(w, h)` builds a sibling on the
> lender's device: it shares the `wgpu::Device`, its `Queue`, the adapter/LUID and the **lost-device
> record** (a sibling must not install a second lost callback, which would replace the lender's, and
> it skips the NVENC probe the lender already ran); it owns everything sized for its own canvas — its
> shader module, bind-group/pipeline layouts, render pipelines, sampler, canvas, read-back slots, UBO,
> and its own shared rings/preview target. `Renderer::new_sharing` returns `None` on the CPU backend,
> so the vertical canvas keeps its CPU compositor exactly as before. `vertical_renderer` (loop start
> and the in-place vertical change) and `rebuild_compositors` (after a loss) all go through it; a
> `Rebuild` settings change (renderer/`gpu_preview`) still creates a fresh device, which is the case
> that genuinely replaces it.
>
> **Measured (test, real device):** a toggle now costs **3.4 ms** — the vertical canvas's pipelines and
> targets on the shared device — against **103.2 ms** for its own device (`Renderer::new` at
> 1080×1920: device + pipelines), a 30× cut on the render thread, and the driver's seconds-scale
> device init/teardown behind the 60 % spike are gone.
> - **Counter:** `ferrous_render::device_creations()` (the serial counter). Test
>   `a_shared_vertical_renderer_creates_no_device`: five vertical toggles create **zero** devices and
>   every sibling reports the program's `device_serial`.
> - **Parity:** `a_shared_device_draws_the_same_pixels_as_its_own_device` composes the same scene on
>   the shared-device renderer and on a fresh device of its own: **byte-identical** `data`.
> - **App check for the owner:** the log should show `render thread on device serial N` once at
>   launch and **not again on a mode toggle**; the 6 s GPU spike goes with it.


---

### R8. `prepare` allocates ~10 vectors per composition, and the engine allocates per-layer plans and cost vectors per frame (MEDIUM)

- **What happens.** Every `prepare_mode` call allocates: `order` (`gpu.rs:5103`), `regions` (`:5116`),
  `keys` (`:5135`), `live_luts` (`:5215`), `views` (`:5233`), `staged` (`:5278`), `bind_groups` (`:5279`),
  `group_inputs` (`:5283`), plus `stale`/`gone`/`used` in the eviction block (`:5177-5208`). It also hashes
  one `TextureView` per drawn layer into `layer_binds` (`:5341`) and re-retains the map every frame (`:5392`).
  On the engine side, per frame: `inputs_of` clones an `Arc` **and** `filters.to_vec()` per layer
  (`render/lib.rs:98-111`, called at `:786`, `:791`, `:1000`), `areas: Vec<f32>` per composition (`:799-805`),
  and a `cpu_ms`/`gpu_ms` `Vec` per composition (`:812-815`, and `vec![0.0; layers.len()]` on every memo hit,
  `:748`). `scene_layers` adds `slots`/`ids`/`jobs` plus one `Vec<GpuFilter>` plan per filtered item and one
  `Vec<Layer>` per compose (`engine/lib.rs:7603-7609`, `7535-7544`).
- **Cost.** ~13 allocations per composition + ~4 per scene item, every frame. Bytes are small but these are
  the only remaining malloc/free traffic on the render thread besides the read-back copies, and §6's gate says
  "no new per-frame allocation in the render/encode hot path" — this is existing debt, not a new violation.
  `heavy` (4.54 ms work) is the row to watch.
- **Proof.** `render_bench heavy` + an allocation counter (the repo has none; `ferrous_render::usage`
  measures process GPU/CPU usage only, `usage.rs`). Cheapest instrument: a counting global allocator behind a
  `cfg(feature)` or `superluminal`/ETW heap sampling, one run, count allocations in a frame. Falsifier: if a
  frame allocates <20 times with 5 layers, the reuse pools are not worth the code.
- **Fix (M).** Keep the scratch vectors on `GpuCompositor` (clear + reuse, like `damage_mark` `gpu.rs:3477`
  already does — this is the existing pattern in the file), `SmallVec<[_; 8]>` for `order`/`keys`, and a
  reusable per-layer cost `Vec` on `Renderer` that `Composed` borrows or `mem::swap`s back. Do not change any
  decision logic.
- **Must not break.** §7.1; the parity tests are untouched (no pixel path changes). GPU-BUDGET **no-increase**.

> **Status (2026-12-08): LANDED (compositor temporaries).** A `Scratch` struct on `GpuCompositor` now owns
> every per-frame temporary of a composition: `order`, `regions`, `keys`, `live_luts`, `views`, `staged`,
> the returned draw list (`groups`) and its input map (`inputs`), the eviction lists, and the cursor sprites'
> two vectors. They are taken out with `take_scratch` (which reserves and counts a *growth*) while the
> composition needs `&mut self`, and put back — by the caller for the returned pair, by `prepare_mode` for the
> rest — so the capacity survives. `reconfigure` does not drop them (a layer count change is the only thing
> that grows them).
> - **Counter:** `scratch growths N` in `pipe/frame` (`PipelineCounters::scratch_growths`, drained per
>   interval like the pass counters).
> - **Test:** `a_steady_frame_grows_no_scratch` — the first frame grows the scratch, a second identical compose
>   grows **0**, and a scene with more layers grows again (the positive control).
> - **Still allocated per frame, by design (not scratch):** `Composed { cpu_ms, gpu_ms }` — the per-layer cost
>   vectors the engine reads through `attribute` (they are part of the return type; changing that touches the
>   engine's API for a cache-shaped value), the `PendingMix` overlay list during a transition, and the memo's
>   `inputs_of` keys (`Arc` + filter Vec clones, one per layer per compose). Those are the next step if this
>   counter is ever seen non-zero with a steady scene.
> - **Pixels:** unchanged — the same values flow through the same code, only the storage is reused.

> **IMPLEMENTED EARLIER, MEASURED NOW (2026-12-08, dev profile, `render_bench -- 10 gpu static`,
> 60 Hz, RTX 4070 Ti SUPER).** The compositor half above was already in the tree; this records its
> cost and the delta, measured with a **counting global allocator in the bench**
> (`FERROUS_BENCH_ALLOC=1`, `alloc: N process allocations over M frames`): every allocation in the
> measured window, all threads.
>
> | over a 10 s run (`static`, 4 layers) | before (fresh scratch per composition) | after |
> |---|---|---|
> | process allocations / frame | 662.09 | **649.26** |
> | the delta | — | **12.8 allocations per composition removed** (matches the audit's "~13") |
> | `scratch growths` | 3311 per 5 s | **0** |
> | `work mean` | 1.29 ms | 1.31 ms |
> | `gpu busy` | 17.56 ms/s (compose 0.31) | 17.55 ms/s (compose 0.32) |
>
> **`work mean` does not move** — 13 allocations per composition are below this row's noise floor,
> exactly as R4 and R5 showed for their allocations. The absolute figure (~650/frame) is process-wide:
> sources, the preview read-back, the audio thread and the logger, none of which R8 touches. The
> `heavy` row reads ~1000/frame for the same reason plus its Link JPEG encoder (out of this audit's
> scope). The parity/truncation test is
> `a_reused_compose_scratch_draws_exactly_the_current_scene`: a compositor that grew its scratch on five
> layers, then **changed to two**, draws exactly two (`layer_draws == 2`) and is byte-identical to a cold
> compositor's two-layer picture — a reused vector that was not truncated would keep a stale layer on
> screen — and the five-layer picture afterwards is byte-identical to a cold compositor's too.
>
> **Still open (the engine half, unchanged by this batch):** `Composed { cpu_ms, gpu_ms }` per-layer
> vectors (including `vec![0.0; layers.len()]` on every memo hit), the memo's `inputs_of` keys (`Arc` +
> filter `Vec` clones per layer per compose), the `PendingMix` overlay list, and `scene_layers`'
> `slots`/`ids`/`jobs`/plans. That is the remaining per-frame allocation traffic, and the instrument
> above is the way to judge it: measure a steady `filters` row before deciding whether it clears the
> audit's own falsifier (<20 allocations per frame with 5 layers).

> **Measured 2026-12-08 — and stopped, because the number does not clear the bar.**
> Method: `FERROUS_BENCH_ALLOC=1` (the counting allocator) on three rows, plus **rate differencing** on
> one row to isolate the per-composition cost — `ring` at 30 vs 60 fps changes only the compose count
> (0.51 → 1.00 composes/frame), so the difference is *per composition*.
>
> | row (6 s, dev profile) | allocations / frame | composes / frame | composed size |
> |---|---|---|---|
> | `ring` @30 (preview off) | 829.18 | 0.51 | 1920×1080 |
> | `ring` @60 | 933.12 | 1.00 | 1920×1080 |
> | **difference = per composition** | **103.9** | 0.49 | — |
> | `static` (preview on) | 895.37 | 1.01 | 1280×720 |
> | `filters` (3 layers + 1 filter) | 950.98 | 1.01 | 1280×720 |
> | `heavy` (+ vertical + Link JPEG) | 1291.01 | 2.01 | 1920×1080 |
>
> Coarse attribution (rate differencing + reading the four sites): of the **103.9 per composition**,
> the engine's own vectors are ~**20–30** — `Composed`'s `areas`/`cpu_ms`/`gpu_ms` (3 with GPU stats on)
> plus `vec![0.0; n]` on a memo hit, `inputs_of` twice per compose (`in_flight`, `memo.put`: 2 Vecs +
> n `Arc` clones + n filter Vecs each, 6 + 18 on three layers), `scene_layers`' `slots`/`ids`/
> `sprite_sets`/`jobs`/`layers` (~5), and `PendingMix`'s overlay list (0 outside a transition). The
> rest of the 103.9 is wgpu's per-submit command encoding, which a process-wide counter cannot
> separate — that is the honest limit of this instrument, and the reason the split is "coarse".
>
> **Decision: not done.** The engine half is ~20–30 of 104 per composition, i.e. **2–4 % of a row's
> 830–1290 allocations/frame** (the baseline is sources, the preview read-back, the Link JPEG encoder,
> audio and wgpu). Removing it cannot bring any row under the audit's own **<20/frame** falsifier — the
> process baseline is two orders of magnitude above it — and the compositor half's 12.8/composition
> moved `work mean` by nothing (1.29 vs 1.31 ms), so 2–3× that (≈20–30, mostly `Arc`/small-Vec clones)
> is expected to be invisible too. R4, R5 and R8-compositor all landed on the same result. The
> instrument is in place (`FERROUS_BENCH_ALLOC=1`) if a future frame budget makes it matter; the four
> sites are named above.


---

### R9. The encoder poll and VRAM walk run every frame even with no consumer, and the VRAM gauge misses the prefix canvas and the fx pool (LOW-MEDIUM)

- **What happens.** `take_pipeline_counters` (`gpu.rs:4088-4120`) runs `poll_encoder_stats` and
  `retain_live_encoder_groups` (`:4091-4092`) and `vram_estimate` (`:4110`, walking every encoder group and
  both spare pools) **every frame**, and `encoders_tick` runs `retain_live_encoder_groups` +
  `poll_encoder_stats` again (`:1977-1978`) — the same work twice per frame when encoding. Nothing allocates,
  so this is cheap, but it is the exact shape P1-4 removed for timestamps ("the hot path must not look up
  environment variables" / "no work when the stats dock is closed", brief §5 P1-4, `engine/lib.rs:4842-4849`).
  Separately, `vram_estimate` explicitly excludes the canvas and the preview target (`gpu.rs:4127-4129`), so
  with B4 on, a run's VRAM row under-reports by **at least one extra canvas** (the prefix texture,
  `gpu.rs:5645`) plus the `Fx` pool (`gpufx.rs:171`, truncated to 12 targets at `:310-311`) — the number
  `pipeline-budget` gates on is therefore not the app's VRAM.
- **Cost.** No allocation; tens of atomic loads + two small walks per frame. **Unmeasured** and likely
  <10 µs. The VRAM under-report is not a CPU cost but a *measurement* defect, which matters more: §3 of
  GPU-BUDGET asks for "dedicated VRAM and total process GPU memory", and the packed answer omits the two
  biggest buffers when tiling is on.
- **Proof.** The GPU stats line prints `vram … MB (encoder / nv12 / spare)` every 300 frames
  (`gpu.rs:5424`); compare it against Task Manager's per-process GPU memory for the same scene — the delta is
  the canvas + prefix + fx pool. For the poll, wrap `take_pipeline_counters` in a `Instant` in a scratch build
  (or just reorder: it is 2 lines to gate).
- **Fix (S).** Add the canvas, the prefix texture and the `Fx` pool to `vram_estimate` as a fourth/fifth term
  (and to `PipelineCounters`, `gpu.rs:188-290`, so `pipeline-budget` prints them); gate the poll behind the
  same `stats_consumer` flag the timestamps use; drop the duplicate `retain`/`poll` from `encoders_tick`.
- **Must not break.** §7.3 (encoder health detection must not lag by more than a frame — a gated poll still
  runs before every submit decision); the budget gate's flatness rule.

> **Status (2026-12-08): LANDED.** Two of the three pieces; the third is deliberately not done (below).
>
> **The VRAM gauge is now the app's footprint.** `vram_estimate` returns five terms and
> `PipelineCounters` gained `vram_canvas_bytes` / `vram_cache_bytes`:
>
> | term | owns |
> |---|---|
> | `encoder` / `nv12` / `spare` | unchanged (the three pools the brief named), so a delta stays attributable |
> | `canvas` | the persistent canvas, the CPU preview target when one exists, a transition's **two scratch pictures + its mask** (R8 was left out of the estimate) |
> | `cache` | the B4 static-prefix texture (one canvas, kept across rebuilds since R5) and the `Fx` pool's free + in-use targets + its parameter buffer |
>
> `vram_bytes` is the **sum of all five** now, and that is the number `pipeline-budget` gates on. The
> printed split keeps its exact shape — `vram N MB (encoder A / nv12 B / spare C) + canvas D MB, cache E MB` —
> because `tools/pipeline-budget.ps1:371` anchors `sessions N, vram N MB (encoder … / spare C)` with a
> closing paren right after `spare`; the new terms are outside it.
> `the_summary_keeps_the_pipeline_budget_anchors` pins that contract (a later counter cannot move the
> anchors and silently break the gate), and the two anchor regexes were run against a real-shaped line.
> **Before/after, 1080p:** an encoder-less still scene with B4 on read `vram … (encoder 0 / nv12 0 /
> spare 0)` = **0 MB**, i.e. the app's whole canvas + prefix were missing; it now reads
> `+ canvas 8 MB, cache 8 MB` (**15.8 MiB**; the gauge prints MiB, 16.6 MB decimal — the same convention
> as R2's 8.29 MB per canvas). A filtered scene adds the pool targets (one per fused pass,
> layer-sized); a preview adds `pw×ph×4`; a transition adds `2×canvas + mask` (15.8 MiB at 1080p).
> 4K with B4 on: +**63.3 MiB** (canvas + prefix = 66.4 MB decimal) before filters. This is a gauge
> correction, not new VRAM.
> `the_vram_gauge_counts_the_canvas_the_prefix_the_pool_and_the_transition` walks it: fresh canvas = one
> canvas, `cache` 0; a prefix build = one more canvas; a filter pass grows `cache`; a preview adds its
> target; a transition adds its two pictures and 1×1 mask; the total is the five terms.
> `render_bench`'s JSON grew `vramMB.canvas` / `vramMB.cache` so the history keeps the split.
>
> **Not folded in, on purpose:** the shared preview rings (`shared_target_vram`) are reported by the engine
> and by the projector row's `ring vram`; adding them to this total would double-count that line. LUT 3D
> textures are user assets (a few hundred KB each) and are also excluded, as the estimate's doc comment says.
>
> **The duplicate per-frame walk is gone.** `encoders_tick` and `take_pipeline_counters` both retained
> dead groups **and** polled every session, so an encoding frame swept the encoders twice. The poll now
> lives where the numbers are taken (once per frame); the tick keeps the retain (it is what drops dead
> groups without waiting for a counter take — three hardware tests spin on `encoder_count()` right after
> a tick). Counter: `encoder polls` in `pipe/frame`; before, an encoding frame read **2.00**/frame
> (tick + take), now **1.00**. Test: `the_encoder_poll_runs_once_per_counter_take` (a tick followed by a
> take polls once, and each take polls once) — it needs no encoder, so it runs everywhere.
>
> **Not done: gating the poll behind `gpu_timestamps`.** The counters are read every frame by the engine
> and published through the FFI status (`engine.rs`), independent of whether the stats dock asked for GPU
> *timestamps*; gating the poll on that flag would report stale `vp blits`/session numbers to a status
> consumer that attached mid-run, and would zero them in a bench run without `FERROUS_GPU_STATS`. The
> walk is a handful of atomic loads per session, so the duplicate was the real cost and it is fixed.

> **Measured 2026-12-08: both are now conditional on something being attached (the last open piece).**
> - **Encoder poll.** `poll_encoder_stats` returns before counting when no encoder group is attached,
>   so both callers (the counter take, and the periodic log tick every 300 frames) are free on an idle
>   compositor. `encoder polls` now reads **0.00/frame** with nothing attached (it was **1.00/frame**).
> - **VRAM walk.** The estimate is split: the canvas/preview/transition and prefix/fx terms are `Option`
>   reads, and the three pool loops (encoder groups, NV12 targets + read-back buffers, spare buffers)
>   run only when `pools_attached()` — three `is_empty`/`is_some` checks. A new `vram walks` counter
>   reads **0.00/frame** on an idle compositor (it was **1.00/frame**) and 1.00 on a take with a pool.
>   No reported term changes: with nothing attached the three pool terms *are* zero.
> - **Numbers** (`render_bench -- 10 gpu light` with the new `FERROUS_BENCH_IDLE=1`, which leaves the
>   program with no consumer: `main canvas rendered 0%`, `gpu busy 0.00`): `encoder polls` 1.00 →
>   **0.00**, `vram walks` 1.00 → **0.00** per frame. `work mean` is **0.01 ms in both** — the walk and
>   the empty sweep are below the frame timer's resolution, which is the honest statement of their
>   cost; the counters are the evidence, not the mean.
> - **What the walk costs when it runs:** `the_vram_walk_costs_microseconds` measures **0.005 µs
>   (5 ns)** per call with an NV12 target attached and no encoder group (so the loop bodies are
>   empty and the cost is the arithmetic). It scales with groups/sessions; still tens of ns.
> - **Tests.** The old `the_encoder_poll_runs_once_per_counter_take` asserted a poll with **no**
>   encoder attached — exactly what this removes — so it is replaced by
>   `an_idle_compositor_polls_no_encoder_and_walks_no_vram` (0 polls, 0 walks, gauge still exact) and
>   `a_vram_walk_runs_once_per_take_when_a_pool_is_attached` (1 per take, not per frame).
>   `the_vram_gauge_counts_the_canvas_the_prefix_the_pool_and_the_transition` still pins the canvas,
>   prefix and fx-pool terms.


---

### R10. Full-screen passes still clear their target first — five sites, four of them new (LOW-MEDIUM)

- **What happens.** Every pass below draws a 4-vertex full-screen quad (the vertex shaders at `gpu.rs:490`,
  `2755`, `2891`, `7369`; the solid-fill quads at `2644`/`2650` cover only their scissor), yet asks for
  `LoadOp::Clear` first:

  | site | what | bytes of wasted fill @1080p |
  |---|---|---|
  | `gpu.rs:5677` prefix build | full canvas | 8.29 MB per build |
  | `gpu.rs:5945` composite | full canvas | 8.29 MB/frame — **this is P3-3, already open** |
  | `gpu.rs:6453` transition scratch ×2 | full canvas each | 16.6 MB/transition frame |
  | `gpu.rs:6654` canvas blit | full canvas | 8.29 MB per published frame (R2) |
  | `gpu.rs:7658` NV12 Y + UV ×2 | 3.11 MB | 3.11 MB/frame while converting |

  The filter pass already does the right thing (`LoadOp::Load`, `gpufx.rs:615-619`, with the reasoning in the
  comment). The composite clear is P3-3 (skip when covered); the other four are the same fix without the
  coverage question — the pass writes every pixel, so `Load` is always safe.
- **Cost.** 8.29 MB (1080p) / 33.18 MB (4K) of write bandwidth per occurrence per frame. Whether that shows
  as GPU time depends on the tile engine; **unmeasured** for the 3D engine (it is fill-rate, and the
  composite's clear is already inside the measured compose time).
- **Proof.** `render_bench static` (blit + composite) and `encode` (NV12 two passes); A/B by changing one
  `LoadOp` at a time and reading `compose GPU ms`/NV12 pass time from `pipe/frame` plus `gpu-probe` 3D %.
- **Fix (S).** `LoadOp::Load` at the four new sites. The composite's needs P3-3's coverage test to skip the
  clear entirely (a `Clear` is still required when the bottom layer does not cover the canvas).
- **Must not break.** §7.8 (CPU parity — none of these touch pixel maths); GPU-BUDGET **no-increase**.

> **Status (2026-12-08): LANDED at the one site that is a true full-screen quad — the NV12 encode. The
> other four stay, and this section's "Load is always safe at the other four" claim is withdrawn.**
>
> **Done:** `Nv12Pass::encode`'s Y and UV passes now use `LoadOp::Load` (the same idiom as the filter pass),
> because each is one 4-vertex quad over its whole target with no scissor and no discard — every texel is
> written. Removed: **3.11 MB per converted frame at 1080p** (Y `2.07 MB` + UV `1.04 MB`), **12.44 MB at
> 4K** — i.e. one full NV12 frame of dead fill for every frame that feeds an encoder or the Link. Not a
> 3D pass removed, only its clear: GPU-BUDGET **no-increase**.
>
> **Proof (fill-and-check):** `the_nv12_encode_overwrites_every_texel_of_both_planes` encodes pure blue,
> then encodes pure red over the same targets and requires the red output to be byte-identical to a red
> encode. Red and blue in BT.709 limited range differ at *every* byte of both planes (Y 63/32, Cb 102/240,
> Cr 240/118, checked in the test), so a texel the quad failed to rewrite would keep blue's value. The
> existing `nv12_matches_a_reference_conversion`, `nv12_default_output_is_unchanged_by_the_scale_uniforms`
> and the new siting pin all pass unchanged — the output bytes are the same as with the clear.
>
> **Why the other four are not this fix** (correcting the section above):
> - `build_prefix` and `record_scratch` (the two transition pictures) draw **layers**, not a full-screen
>   quad. Where no layer covers the target, the clear *is* the background — a `Load` there would keep the
>   previous build's or the other scene's pixels.
> - The composite pass is P3-3: `Clear` is required unless the bottom layer is known to cover the canvas.
> - `blit_canvas_to` is no longer a pass at all: R2 made it a `copy_texture_to_texture`, which never clears.
>
> **Preview clear — landed 2026-12-08.** `PreviewPass::draw` (`gpu.rs`, label "preview") is a single
> full-screen quad with no scissor and no discard, so its `LoadOp::Clear` was the same dead fill —
> ~0.52 MB per published preview frame (480×270×4) while the CPU preview is on. It now takes
> `LoadOp::Load` (`preview_load_op`, `PREVIEW_CLEAR = false`, `gpu.rs:8476-8488`), and the geometry half
> is pinned without a device by `the_preview_quad_covers_every_pixel_centre_at_every_size`
> (`gpu.rs:9694`): at every preview size the dock can ask for, every pixel centre maps inside the strip,
> so nothing can keep an old texel. GPU-BUDGET no-increase; the preview output bytes are unchanged.

---

### R11. Two `compose` counters do not mean what they read (LOW, measurement)

- `record` increments `compose_passes` unconditionally (`gpu.rs:5808`), including a 0-tile frame that records
  no draw and the second `record` of a pipeline prime — so `compose passes 1.00` on `static` (measured,
  `RESULTS-PERF-BATCH.md:14`) is "one submission", not "one composition". It also counts `draw_scratch`
  twice per transition (`gpu.rs:6443`) plus the mix (`:5808`), matching the 3.00 in `GPU-BUDGET.md:109`.
- **Why it matters.** P3-5 and R1/R13's wins are invisible in the one number a reviewer looks at.
- **Fix (S).** Increment only where a pass is actually begun (or add `compose_submits` next to it), and print
  `tile: n/n` in the `pipe/frame` line. No behaviour change.

> **Status (2026-12-08): LANDED (the honest second counter; `compose passes` keeps its meaning).**
> Renaming `compose_passes` would invalidate every `pipeline-budget` baseline (`compose passes/frame` is a
> check), so it stays "one per `record`, i.e. submissions" and is now documented as that. A new
> `compose_draws` counts the submissions that actually **began a pass**:
> - tile mode: 1 only when the damage plan has runs (`draw_damage_tiles` returns before `begin_render_pass`
>   when it is empty — the still-frame case);
> - the transition mix: 1;
> - a full compose: 1;
> - `record_scratch` (each of a transition's two scene pictures): 1.
>
> So a transition reads **3 passes / 3 draws** (unchanged counting for passes), a pipeline prime on a
> tile-safe scene reads **2 / 1** (the second record only copies the finished canvas out; on a
> non-tile-safe scene both records really do draw, so it reads 2 / 2), and a still tile frame with a live
> ring reads **1 / 0** — the frame that made `compose passes 1.00` look like work.
> - **Counter:** `compose passes {:.2} ({} draws)` in `pipe/frame` and `compose {} ({} draws)` in the
>   `GPU stats:` line; `PipelineCounters::compose_draws` is also in `render_bench`'s `counters` JSON.
> - **Tests:** `a_still_tile_frame_is_a_submission_but_not_a_composition` (first frame 1/1, same picture
>   1/0, a damaged tile 1/1) and `a_transition_counts_its_two_scene_pictures_and_the_mix_as_draws` (3/3).
> - **Before/after:** a still scene's `compose passes 1.00` is now `compose passes 1.00 (0.00 draws)`;
>   a moving scene keeps draws ≈ passes. The `compose passes` **values** and every baseline are unchanged.
> - **2026-12-08 (the published/skipped half).** Draws alone still could not say whether a frame *published*,
>   so three loop-counted counters complete the set: `compose_skips` (frames the program ring's rate gate
>   served from the previous picture — R1), `ring_publishes` (frames a slot was handed to the ring's
>   consumers) and `ring_gated` (frames the rate gate suppressed). `pipe/frame` now reads
>   `compose passes 0.50 (0.50 draws)` and `program ring 150 published, 151 gated, 150 composes skipped`;
>   the draws number is printed `{:.2}` (it was a raw float: `0.4990859232175503`). The publication
>   counter pair is printed `publication copies 25, reused 5` — `skipped` was wrong there, because such a
>   slot *was* published, just without a copy. Tests: `the_summary_says_composed_from_published_from_skipped`
>   (the three numbers stay distinct through `since`), `an_unchanged_scene_costs_no_compose_draw` (a memo hit
>   is 0 passes, 0 draws — and 0 skips, because it is not the rate gate).

---

### R12. ~65 `shared.*` lock acquisitions per frame, and one of them can be held across a full collection clone (LOW-MEDIUM)

- **Counted in the loop body** (`engine/lib.rs:4771-6719`): `outputs` 8× (`4853`, `5157`, `5236`, `5282`,
  `5305`, `5843`, `6060`, `6581`), `links` 5× (`5097`, `5122`, `5228`, `5234`, `6120`), `shared_preview_support`
  5× (`4944`, `4946`, `5085`, `5516`, `6215`), `frame_notify` 4-5× (`6035`, `6047`, `6181`, `6193`, `6478`),
  `studio_scene` 3×, `shared_preview` 4×, plus ~10 singles. This is P3-10, which is already open; the new
  information is the count and one concrete hazard: `Engine::set_scenes` builds the new collection **under**
  the lock (`engine/lib.rs:2442-2445`: `Arc::new(scenes.clone())` inside `shared.scenes.lock()`), while the
  loop takes that lock every frame (`:4972`). A large collection edit therefore stalls the render thread for
  the duration of a deep clone.
- **Cost.** Each uncontended lock is ~20 ns; the hazard is the tail. **Unmeasured** — needs a lock-hold
  timer or ETW contention sampling on `scenes`/`outputs`.
- **Proof.** Add a `Instant` around the `scenes` lock in `render_loop` for one run, or run the render thread
  under Superluminal/ETW and sort by wait time; the UI-side edit path (`set_scenes`) is the trigger.
- **Fix (S).** Build the new `Arc` **outside** the lock and `store` it (it is already an `Arc` swap). Then
  P3-10's snapshot for the rest.
- **Must not break.** §7.1 (render thread never blocks on a UI-thread operation).

> **Status (2026-12-08): LANDED (the deep work is out of the critical section).** `Engine::set_scenes` now
> goes through `install_scenes(&Mutex<Arc<SceneCollection>>, &SceneCollection, on_swap)`:
>
> | old critical section (under `shared.scenes`) | now |
> |---|---|
> | `**s != *scenes` — a deep equality of every scene, item and source | outside: the same compare, on an `Arc` clone taken with a lock hold of one pointer copy |
> | `Arc::new(scenes.clone())` — the whole collection cloned | outside |
> | the `Arc` swap | still under the lock |
> | `studio.reconcile(&old, &new)` + `studio.index_in` + the `studio_scene` store | still under the lock, inside the same section |
>
> **What the lock now protects:** the `Arc` publish and the `scenes -> studio -> studio_scene` order — the
> studio index can never name a collection the render loop cannot see yet. The render loop's read
> (`shared.scenes.lock().clone()`, one pointer copy) is what the write lock could stall; the render thread
> never waits for a clone any more.
>
> **Measured** (`scene_swap_tests::a_scene_swap_holds_the_lock_for_the_swap_not_for_the_clone`, a test-only
> `Instant` around the held section, `LAST_SCENE_SWAP_HOLD_NS`):
>
> | collection | old critical section | new lock hold |
> |---|---|---|
> | 300 scenes × 20 items | **1.18–1.31 ms** (7–8 % of a 60 fps frame) | **median 0 ns, max ≤ 100 ns** (the timer's ~100 ns resolution) over 21 swaps |
> | 8 scenes × 4 items (a typical project) | **2.9 µs** | same (below timer resolution) |
>
> So the hold no longer scales with the collection; the render thread's block on that lock is bounded by the
> pointer swap, not by the edit. The *frame-level* confirmation (longest frame during a rebuild) needs the app:
> `FERROUS_PERF_LOG=1`, start a 1080p60 stream with a live scene, add/remove a source, and read the `frame`
> line's work max and the `pipe/frame` work max — the unit test cannot give a frame, only the lock hold that
> causes it.
>
> **Tests:** `a_reader_sees_the_old_or_the_new_collection_never_a_partial_one` (the render loop's read runs on
> its own thread while 60 swaps land: every snapshot is complete and consistent, both collections observed),
> `an_unchanged_collection_is_not_republished_and_a_changed_one_reports_the_pair` (an equal collection keeps
> its `Arc` and emits nothing; a changed one swaps once and the callback sees old/new), plus the hold test
> above. `cargo test -p ferrous-engine --lib`: 128 pass.
>
> **Still open (the rest of R12/P3-10):** the ~65 acquisitions per frame (a per-frame snapshot) — unchanged.

---

### R14. Damage tiles are correctly enabled/disabled, with two documented ceilings — no action, recorded so it is not "fixed" twice

Verified, because the brief asks for "damage tiles disabled when they should apply":

- A defaults-only filter plan is **empty** (test `plan_drops_identity_defaults_but_keeps_real_filters`,
  `filters.rs:859-873`), so `layer_tile_safe`'s `filters.is_empty()` (`gpu.rs:2593`) does **not** collapse
  tiling for an untouched filter. Good.
- Any *real* filter, a non-Normal blend or a rotation drops the whole frame to a full compose
  (`gpu.rs:2584-2594`, `5501-5503`). Conservative and documented (`gpu.rs:2580-2583`).
- A full-screen moving capture marks every tile (`gpu.rs:5536-5545`) and falls back by the 50 % rule
  (`gpu.rs:5549`) — nothing to save there, correct.
- A shared GPU frame's `identity()` is the fresh empty `Arc` `from_gpu` allocates (`frame.rs:82-91`,
  `frame.rs:115-117`), so a *still* capture is always treated as changed: tiles redraw it, and it can never
  join the static prefix. Correct (the engine cannot know), but it means "still capture" never reaches the
  `static` row's numbers.

---

## 1b. What remains open after the 2026-12-08 batch

R1, R3, R4, R5, R6, R8 and R9 are landed and measured; R2/R2b, R7, R11 and R12 landed earlier. This is
every finding that still has something to do. **Code** = a change is needed; **measurement** = the code
is in and the number is not (usually because it needs the app, which no agent run may start).

| item | severity | what is open | code / measurement |
|---|---|---|---|
| **R13** | HIGH | the re-prime is fixed (c) and **measured** with the new `FERROUS_BENCH_RING_AUX` row: the program's own composes are unchanged by an aux compose (0 frames/s pay a full compose *because of* the aux), and the prefix still hits. What remains is **A4**'s cost — the aux compose is itself a second full compose on the shared canvas (+0.48 composes/frame, 0.93 ms read-back wait at 30/s). Removing it needs (a) a second canvas or (b) an aux target: both raise VRAM (**+8.29 MB @1080p**), a `GPU-BUDGET` **needs-proof** change | code, **owner decision** (VRAM) |
| **R7** | MEDIUM | the device and the loop now survive a settings change; the wall-clock hitch it used to cause is **unmeasured** (needs the app: log lines + interval) | measurement (owner) |
| **R8** | MEDIUM | the **engine half**: `Composed { cpu_ms, gpu_ms }` per-layer vectors (incl. `vec![0.0; …]` per memo hit), the memo's `inputs_of` `Arc` + filter-Vec clones, `PendingMix`'s overlay list, `scene_layers`' `slots`/`ids`/`jobs`/plans. The compositor half is measured (12.8 allocations/composition removed); the rest may sit under the audit's own <20/frame falsifier — the new `FERROUS_BENCH_ALLOC` allocator decides it | code + measurement |
| **R10** | LOW-MEDIUM | closed by decision, one item open: the composite clear is **P3-3** (needs proof the bottom layer covers the canvas). NV12 and the preview pass use `Load`; `build_prefix`/`record_scratch` draw layers (their clear *is* the background); `blit_canvas_to` is a copy now | code (P3-3 only) |
| **R12** | LOW-MEDIUM | the ~65 `shared.*` lock acquisitions per frame (a per-frame snapshot). The scene-swap hold is fixed and measured; the frame-level hitch of a large edit is not | code + measurement |
| **Q4** | watch | the cursor's `invert` flag is not in `PrefixLayerKey`; unverified, probably harmless (the cursor frame changes identity when the flag does) | measurement / verification |
| R14 | — | no action: the two ceilings are recorded so they are not "fixed" twice | — |
| R1, R2, R2b, R3, R4, R5, R6, R9, R11 | — | landed; R1/R3/R4/R5/R6/R9 measured in this batch | — |

**Compose at the consumer's size (P0-6; lever "E", 2026-12-08).** Implemented earlier, measured now:
`compose_size` (`engine/lib.rs:686`) already composes at the **preview's** width when the preview is
the only consumer, and at the base whenever a base consumer exists (a shared ring, studio, a
transition, a vcam, an encoder, an FFmpeg output that needs base, a Link, multiview, a projector, a
nested scene, or an in-process GPU encoder). The app's preview width (dock `fit()`, 64-px steps) is
the size; `compose_size` rounds it to even and derives the height from the base aspect, capped at the
base; a grow to base is immediate, a shrink waits two frames, and a refused resize falls back to base.
Measured on the `static` row (base 1920×1080, preview 1280, no output), with the `FERROUS_COMPOSE_BASE`
A/B switch: **1920×1080 (2.07 MPix/frame, work mean 1.25 ms) → 1280×720 (0.92 MPix, 1.10 ms)**,
`gpu busy` 17.61 → 17.49 ms/s (the bench's other 17 ms/s is the preview read-back, unchanged in size).
For the owner's shape (2560×1440, ~480-px pane) that is **3.69 → 0.13 MPix/frame** (221 → 7.8 MPix/s).
The **shared preview ring still forces base** (`any_shared_wanted`): shrinking for it needs the ring's
slots at the preview size plus a *scaled* publication — a blit pass where R2 has an exact copy today,
i.e. a `GPU-BUDGET` **needs-proof** change, not a rule change. The cache follows the size:
`Renderer::set_canvas_size` drops the memo, the frame pool, the in-flight picture and forces a draw,
and `GpuCompositor::reconfigure` drops the prefix target and bumps the canvas generation, so a
preview-size entry can never be served to a full-size consumer.

**The in-process encoder no longer forces base (2026-12-08).** It never needed the *canvas* at its
size: `zero_copy_config` sets `Config::input` (the group's BGRA slot and the canvas→slot copy size) and
the video processor scales the slot to `output` when they differ. `input` was the base canvas, so a
1080p stream on a 4K canvas copied 4K every frame and held 4K slots. `input` is now the encoded size,
the loop puts the canvas there through the existing in-place `set_canvas_size` before attaching, and an
encoded output is an ordinary size consumer in `compose_size` (it no longer sets `force_base` alongside
a shared ring, studio, transition, vcam, base-needing FFmpeg output, Link, multiview, projector or a
nested scene). Measured on the `encode4kheavy` row (same scene, 1080p h264_nvenc stream): compose
3840×2160 → **1920×1080**, `gpu busy` 33.62 → **25.74 ms/s**, compose GPU 6.85 → 4.59, slot copy
31.6 → **7.9 MB/frame**, VRAM 174 → **80 MB** (the encoder term 24 MB), CPU 7.59 → 7.31 ms. Pixels:
the encoder's `input` now equals `output`, so the VP no longer downscales — the picture comes from a
1080p compose instead of a 4K one downscaled, a resampling difference (same tolerance class as the
preview's P0-6), with the same encoded size, cadence and bitstream behaviour (1 submit, 1 vp blit,
1 slot copy per frame).



---

## 2. Correctness / quality risks in the hot path

### Q1. The default output scaler is one bilinear tap, so it is correct at exactly 2:1 and under-samples beyond it (MEDIUM, quality)

> **Read-time caveat:** the NV12 pass was being edited while this audit was written. Anchor on
> `fn sample_rgb` → its `default:` branch (`textureSample(source, samp, uv)`), and on the `Nv12Filter`
> mode list. (**Updated 2026-12-08:** the `Area` mode now exists — see the status at the end of this
> section; `of(Area) => Area`, which resolves back to the tap at 2:1 and below.)

- **What happens.** `Nv12Pass`'s default mode is the plain `textureSample(source, samp, uv)` (`gpu.rs:7447-7449`),
  and `output_scale_filter` always returns `Auto` (`engine/lib.rs:687-689`). Where that lands depends on the
  ratio:
  - **exactly 2:1** (4K→1080p, 1440p→720p): each output pixel covers 2×2 source texels and the pixel-centre
    tap has bilinear weights of 0.25 each — it *is* the 2×2 box average. Correct, and that is why the measured
    4K→1080p row was good (SSIM 0.999546 for the default, P1-1 result) and why parity held.
  - **> 2:1** (3840→1280 = 3:1 for a 720p output, 3840→960 for 540p): the footprint is 3×3 or more and the
    single tap reads 2×2 of it — roughly half the source texels are **never sampled**. That is an aliasing
    (shimmer/line-doubling) case, not a sharpening case.
  - **fractional** (2560→1920 = 1.33:1, 4K→1600): the tap's 2-wide footprint lands on 1.33 texels and phase
    varies per pixel — uneven softening, visible on straight edges.
  The **layer** shader solved this class with `shrink_sample`: it switches to an up-to-8×8 tap average as soon
  as the footprint exceeds 1.25 texels (`gpu.rs:509-533`, `623-625`). The output scaler has no equivalent.
- **Why it was invisible.** P1-1's "Default (Auto/Bilinear) pixel-identical" (`REBUILD-PROGRESS` /
  brief §5 P1-1 result) is a **parity** statement against the pre-P1-1 path (which also used one tap), not a
  quality statement — and the bench scene is 4K→1080p, the one ratio where the tap is exact. The gap was even
  acknowledged in-tree: `Nv12Filter::of` used to say "the GPU pass has no area mode yet" (`Area =>
  Self::Bilinear`), with nothing tracking it as a task. (Now implemented and the default — see the status.)
- **Cost.** Aliasing on fine detail (text, HUD, thin lines, patterned surfaces) for any output below half the
  canvas per axis. No CPU or VRAM cost; it is a picture-quality defect at 3:1 and worse, in the same family as
  AUDIT-ENCODE A3's Lanczos finding and P1-8.
- **Proof.** Extend the existing harness rather than inventing one: `nv12_scale_bench`/`nv12_scale_dump`
  (`gpu.rs:8264`, `:8315`) already build a text scene and a reference reduce, and
  `nv12_bicubic_is_closer_to_a_quality_downscale_than_bilinear` (`:8232`) is the comparison shape. Add a
  **3:1** size (e.g. 1920×1080 canvas → 640×360, which the parity test at `gpu.rs:8171` already uses for the
  vertical target) and report VMAF/SSIM for default vs box vs bicubic at a fixed bitrate.
- **Fix (S).** Fold the layer shader's box/average branch into `sample_rgb` above ~1.25 (the `dpdx/dpdy`
  footprint pattern is at `gpu.rs:7078-7088`). It needs source/target sizes, which the uniform already carries
  (`Nv12Params.src/dst`, `gpu.rs:7351-7355`), so no new binding.
- **Class.** **needs-proof**: more taps = more fragment work, so it must hold every engine flat at the same
  fps *and* improve the picture (GPU-BUDGET §2). Opt-in or ratio-gated, never a silent default for the 2:1
  case that is provably exact — `nv12_default_output_is_unchanged_by_the_scale_uniforms` (`gpu.rs:7405`) is the
  test that must stay green for 2:1.

> **Status (2026-12-08): IMPLEMENTED, MEASURED, AND NOW THE DEFAULT beyond 2:1.** The area/box filter is a
> new shader mode (`Nv12Filter::Area`, uniform constant 4) with no new pass and no new binding; the engine's
> `Auto`/`Bilinear` setting now resolves to it **above 2:1** and back to the single tap at 2:1 and below.
>
> **The threshold rule, as a pure function** (`resolve_nv12` + `Nv12Filter::resolved`):
> `down = max(src.w/dst.w, src.h/dst.h)`; **the area filter is selected only when `down > 2`**; at
> `down <= 2` it resolves to the tap. 2 is the boundary because at exactly 2:1 the tap sits at the centre of
> a 2x2 group and its four bilinear weights are 0.25 each — mathematically *the* 2×2 box average (and at 1:1
> an exact texel), so an area box adds taps for nothing; beyond 2:1 the tap reads 2×2 of a 3×3-or-larger
> footprint and under-samples. Tested at 1.9, 2.0, 2.1, 3 and 4
> (`the_area_mode_is_selected_only_beyond_two_to_one`), and
> `the_area_mode_is_bit_identical_to_the_tap_at_and_below_two_to_one` proves 1:1 and 2:1 are byte-identical
> **between the modes** on a device.
>
> **The A/B knob and the escape hatch.** `FERROUS_NV12_SCALE` (read once at startup, like
> `FERROUS_GPU_STATS`): unset = the new default (area beyond 2:1); `area` selects it explicitly;
> **`auto` / `bilinear` / `tap` restore the pre-Q1 single tap at every ratio, byte for byte** (the escape
> hatch). An explicit Bicubic/Lanczos/Point setting is honoured under the default too. Reported as
> `nv12 filter <name>` in the `pipe/frame` line (and `GPU stats:`), plus one `NV12 scale: SRC -> DST, <mode>`
> log line per (re)built pass.
> Tests: `the_scale_override_defaults_to_area_with_auto_as_the_escape_hatch`,
> `the_escape_hatch_restores_the_pre_q1_tap_at_three_to_one` (the hatch's output equals the CPU tap formula
> at 3:1 and differs from the default).
>
> **How it is implemented (exact, not a blur).** `area_exact` sums `textureLoad`s with the **exact coverage**
> each source texel has inside the output pixel's footprint (`cover`), so fractional ratios get symmetric
> weights and no energy leaks from the neighbouring footprint. `AREA_MAX_TAPS = 5` covers a footprint of up
> to 5 source texels per axis; beyond 5:1 the taps could not cover it, so `area_grid` takes a 4×4 stratified
> sample instead. Cost per **luma** pixel: 3:1 exactly = **9 loads**, 4:1 = 16, a fractional ratio up to 5:1
> = up to 25, versus **1 bilinear sample** for the tap (the chroma pass has a quarter of the pixels).
>
> **Owner-measured (4K canvas, `nv12_scale_bench`, 200 frames):**
>
> | ratio | tap | area | delta |
> |---|---|---|---|
> | 4K→720p (3:1) | 0.296 ms/frame | **0.409** | **+0.113 ms** (0.7 % of a 16.7 ms frame) |
> | 4K→1080p (2:1 control) | 0.480 | 0.465 | the same path (resolves to the tap), bit-identical |
>
> **Owner-measured, picture and bits (`nv12_scale_dump` scenes):**
>
> | metric | tap | area |
> |---|---|---|
> | 4K→720p 1-px line pair, Y stdev | 109.50 (full-contrast moiré) | **36.50** |
> | 4K→720p text, Y PSNR vs an anti-aliased Lanczos-3 reference (CPU) | 20.63 dB | **30.90 dB** |
> | 4K→720p line pair, Y PSNR vs the same reference | 7.30 dB | **17.01 dB** |
> | text encode size at the same settings | 1427 KB | **951 KB** (aliasing cost 50 % more bits) |
> | text, tap vs area | — | SSIM 0.928, PSNR 21.7 |
> | 2:1 control, Y mean &#124;Δ&#124; between the modes | — | **0.00** |
>
> Visual: `docs/screenshots/nv12-scaler-q1.png`.
>
> **Reference correction (the dump shipped a bug, fixed here).** Q1's first dump wrote its "Lanczos-3
> reference" with `cpu_scale_luma(.., 2)`, which evaluates the kernel at the *output* grid: at an integer
> ratio every non-zero tap is `sin(pi*k) = 0`, so it degenerated to a point sample and was **byte-identical
> to the tap** (the owner's SHA-256 check caught it; every "absolute PSNR" was a self-comparison reading
> `inf` for the tap). The reference is now `cpu_lanczos_downscale`: Lanczos-3 with the kernel **stretched by
> the ratio** (`w(t) = lanczos3((t-p)/s)`, `p ± 3s`, normalised), i.e. a real low-pass of the same family as
> `ffmpeg -flags lanczos` — neutral because it is neither the box the area mode implements nor the tap. The
> dump prints each mode's Y PSNR against it, and `the_scale_reference_is_a_real_resampler` pins it (line-pair
> spread: reference 4.69, tap 109.50, and `cpu_scale_luma(.., 2)` 109.50 — the bug reproduced and rejected).
>
> **Exactness, on a device:** `the_area_mode_removes_the_moire_the_tap_keeps` compares the GPU's area output
> at 3:1 with a CPU **exact 3×3 box** of the canvas: mean &#124;Δ&#124; **0.237** codes over the whole
> picture, DC 114.42 vs 114.46.
>
> **The A/B material, scripted.** `nv12_scale_dump` writes both sides' **NV12** streams to
> `%TEMP%\ferrous-nv12-scale\{auto,area}\` — `text3_1280x720.nv12` (30 frames), `moire3_1280x720.nv12`,
> `control2_1920x1080.nv12` — plus the reference Y planes under `reference\`, and **prints the exact ffmpeg
> pair** (encode each at `-b:v 8M`, then `ssim;psnr`, `libvmaf`, and the `crop=64:64` PSNR at the moiré's
> centre). `auto\` is the tap side of the pair: after the default flip that is the escape hatch, and it is
> what the pre-flip table calls "auto (tap)". `the_scale_dump_writes_both_modes` proves both subdirectories.
>
> **The bench** (`nv12_scale_bench`, ignored) has rows for both modes at 3:1 and the 2:1 control (labelled
> "tap (escape hatch)" and "area (the default)"), prints the resolved mode next to each ms/frame, and keeps
> the bicubic/lanczos reference rows. The two 1080p rows read the same ms/frame and the same pixels.
>
> **Outcome:** `GPU-BUDGET.md` §2 row (needs-proof → proven), `POLISH-LEDGER.md` §4. No new pass, no new
> texture, no new binding; ≤2:1 untouched.

### Q2. Bicubic/Lanczos ringing leaves the limited-range YUV code space (MEDIUM, quality hypothesis)

- **What happens.** `kernel_rgb` returns an unclamped weighted sum (`gpu.rs:7411-7432`), `fs_y` maps it to
  `(16 + 219×luma)/255` (`:7454-7456`) and `fs_uv` to `(128 ± 224×c)/255` (`:7458-7465`), with no clamp to the
  nominal 16-235 / 16-240 window. A negative or >1 luma after Catmull-Rom/Lanczos therefore writes Y outside
  16-235 (clipped only by the `R8Unorm` target at 0/255), i.e. a studio-swing violation handed to the
  encoder.
- **Evidence it is real, indirectly:** the output-scale note records bicubic raising SSIM (0.9589 → 0.9924)
  but **lowering VMAF** (99.14 → 97.61) on a 4K→1080p text scene and attributes it to Catmull-Rom ringing at
  a fixed kernel size (`engine/lib.rs:681-686`). Out-of-range Y is a plausible second cause.
- **Status: hypothesis.** The experiment settles it: run `nv12_scale_dump` (`gpu.rs:8315`) on the high-contrast
  text scene with `Bicubic`, histogram the dumped Y plane, count samples <16 and >235, then repeat with a
  clamp added. If the counts are non-trivial and VMAF moves, the clamp is part of the fix; if VMAF does not
  move, the fixed kernel footprint is the whole story and this closes as "not the cause".
- **Fix (S, zero GPU cost).** `clamp(luma, 0.0, 1.0)` before the range mapping in `fs_y`/`fs_uv` (one
  instruction per pixel). Keeps the picture legal for every decoder.
- **Class.** **no-increase** (no pass, no bytes; clamps only affect out-of-range values that are currently
  illegal anyway). Still a pixel change on the opt-in filters only, so it needs the SSIM/VMAF note.

### Q3. NV12 chroma is computed from the **top-left** luma sample of each 2×2 block, not averaged over it — and the code's own doc claims otherwise (MEDIUM, correctness)

> **Read-time caveat:** the NV12 pass was being edited while this audit was written. Anchor on
> `fn fs_uv` in `NV12_SHADER` and on `fn sample_rgb`; both are quoted below.

- **What happens.** `fs_uv` runs over a `dst`-sized target whose `uv` is parameterised over the same [0,1]
  quad (`gpu.rs:7369-7375`; the chroma target is `(w/2, h/2)` of the destination, `gpu.rs:7510`, `7617`). For
  output chroma pixel `i` the sample lands on
  source texel coordinate `2i + 0.5` (derivation: `u = (i+0.5)/(dw/2)`, texel coord `u·sw − 0.5 = 2i + 0.5`
  when `sw = dw`), i.e. **exactly luma texel `2i`** — the top-left of the 2×2 block, with no box average.
  The correct Cb/Cr for that chroma sample is a function of the whole 2×2 RGB block (or at least the block
  average, which is what `swscale`/OBS do).
- **The code disagrees with itself.** The `Nv12Pass` doc comment states "a half-size chroma pass, whose
  sample at each 2x2 block's centre averages the block" (`gpu.rs:7418-7421` as read). `fs_uv` does not
  average anything — it samples one point. Either the doc describes an intent that was never implemented or
  a block average was removed. That contradiction is worth resolving whichever way the measurement lands.
- **Consequence.** A ~0.5 luma-pixel chroma shift plus chroma aliasing relative to the CPU reference. It is
  inside the existing tolerances — `nv12_matches_a_reference_conversion` (`gpu.rs:7864`) and
  `nv12_sources_convert_on_the_gpu_byte_for_byte_like_the_cpu` (`render/lib.rs:1799`) — so it is a *parity
  tolerance*, not a crash. Visible on saturated red/blue edges (text on a coloured background).
- **Status: code-derived, unverified visually.** Experiment: `nv12_scale_dump`-style dump of the UV plane for
  a one-pixel vertical red/black edge, compared with `ffmpeg -pix_fmt nv12` on the same BGRA (or with
  `nv12_to_bgra`'s CPU path, which documents "chroma is not interpolated", `frame.rs:137-138`).
- **Fix (S).** Average the 2×2 block in `fs_uv` (4 `textureLoad`s at the block corners) and centre the sample
  on the block, or sample at the block centre with a box filter. Cost: 3 extra taps per *chroma* pixel —
  a quarter of the pixel count, so the pass's cost barely moves.
- **Class.** **needs-proof** (more taps) and it **changes pixels**, so: SSIM/VMAF against the CPU conversion
  plus a product note. Do not "fix" it inside a perf PR.
- **Must not break.** §7.8 (CPU fallback matches the GPU picture — the CPU converter would need the same
  block average, or the two diverge; the byte-for-byte test is the gate).

> **Status (2026-12-08): SETTLED — the code was already the block average; this finding is withdrawn and
> corrected. No pixel change, no flag.**
>
> **Where the derivation went wrong.** `fs_uv` samples at `v.uv = (i+0.5)/uw`, and WebGPU puts texel
> centres at half-integers, so the sample position in texel units is `2i+1` horizontally and `2j+1`
> vertically — the **corner where the four texels of the 2×2 block meet**, i.e. the block's centre. A
> bilinear tap there has weights 0.25 on each of the four texels: it *is* the 2×2 average, which is what
> the `Nv12Pass` comment says. The audit read `2i+0.5` (the same point in the half-texel-shifted
> derivation) as "texel `2i`" — i.e. as if the sampler were nearest — and so concluded "no average".
>
> **Measurement (`nv12_chroma_siting_dump`, 1:1, BT.709 limited).** UV bytes of the GPU output against a
> 2×2-block-average reference and against the block's top-left texel:
>
> | frame | size | vs 2×2 block | vs top-left texel |
> |---|---|---|---|
> | red\|black vertical edge, **even** column | 1920×1080 | 0 / 1,036,800 differ (0.00 %), max 0 | 0 (0.00 %), max 0 (the blocks do not straddle) |
> | red\|black vertical edge, **odd** column | 1920×1080 | **0 (0.00 %), max 0** | 1,080 (0.10 %), max **56**, mean 0.036 |
> | red\|black horizontal edge, odd row | 1920×1080 | **0 (0.00 %), max 0** | 1,920 (0.19 %), max **56**, mean 0.064 |
> | red glyphs on black (`text_scene` shape) | 1920×1080 | **0 (0.00 %), max 0** | 1,100 (0.11 %), max **56**, mean 0.037 |
> | odd vertical edge | 3840×2160 | 0 (0.00 %), max 0 | 2,160 (0.05 %), max 56 |
> | horizontal edge | 3840×2160 | 0 (0.00 %), max 0 | 3,840 (0.09 %), max 56 |
> | red glyphs on black | 3840×2160 | 0 (0.00 %), max 0 | 1,050 (0.03 %), max 56 |
>
> **The profile across the odd edge** (five chroma columns either side, Cb then Cr): the GPU reads
> `… 128, 115, 102 …` / `… 128, 184, 240 …` — the half-red block is `Cb 115, Cr 184`, exactly the block
> average. A top-left sample would read `128` / `128` there (the black texel) and only reach `102` / `240`
> on the all-red block: a **56-code Cr jump one block later**, not seen.
>
> **`ffmpeg` agrees where a siting difference would show.** `-f rawvideo -pix_fmt bgra` → `-pix_fmt nv12`
> with BT.709 limited (`scale=in_color_matrix=bt709:out_color_matrix=bt709:in_range=pc:out_range=tv` *and*
> libzimg `zscale=matrixin=709:rangein=full:matrix=709:range=limited`; both give identical files):
> **Y and UV byte-identical** on both vertical edges at both sizes (0 differing bytes); the horizontal edge
> differs on 0.19–0.37 % of UV bytes by ≤ 6 and the glyph frame on ~25 % by ≤ 7 (mean ~0.95). That residual
> is ffmpeg's vertical chroma phase/rounding against a block average — it is *ffmpeg* that is not the exact
> block average there, and it is 1–2 % of a code, far from the 56-code siting step.
>
> **The Y plane is untouched, measured:** Y vs the per-pixel BT.709 luma of the composed canvas = **0 bytes
> differ, max 0** on every frame at both sizes. Y is a separate pass sampling at luma texel centres; the
> chroma siting cannot enter it.
>
> **Pin:** `nv12_chroma_is_the_2x2_block_average_not_the_top_left_texel` (odd edge, so one block straddles:
> asserts the GPU's Cr there is the block average within 2 codes and ≥ 20 codes away from the top-left
> sample, which is the assertion a "top-left" code change fails) plus the Y-plane assertion above.
> `nv12_chroma_siting_dump` is the `#[ignore]`d instrument that produced the tables and writes the
> `.bgra`/`.nv12` pairs to `%TEMP%\ferrous-nv12-siting`.
>
> **Decision:** no code change and **no flag** — the default output is already the documented siting and the
> `Nv12Pass` comment is correct. What *is* real is Q1's under-sampling at ratios below 2:1 (the chroma tap
> then reads 2×2 of a 4×4 footprint at 2:1), which Q1's area mode now covers (default beyond 2:1).
>
> **For any future siting change** (and for Q1), the encoder-level pair, A = the current build, B = the
> variant, both at the same bitrate against the lossless source. A siting change shows on one frame, so the
> dumped frame repeated for 10 s is enough to rank it (`-stream_loop -1 -t 10`); for Q1 use a moving
> `text_scene_shifted` sequence instead:
>
> ```powershell
> # A.nv12 / B.nv12 are the same source's outputs (the dump's one frame, or a dumped sequence).
> ffmpeg -y -stream_loop -1 -t 10 -f rawvideo -pix_fmt bgra -s 1920x1080 -i src.bgra -c:v libx264 -crf 0 -pix_fmt yuv420p ref.mkv
> ffmpeg -y -stream_loop -1 -t 10 -f rawvideo -pix_fmt nv12 -s 1920x1080 -i A.nv12 -c:v libx264 -b:v 8M -pix_fmt yuv420p A.mkv
> ffmpeg -y -stream_loop -1 -t 10 -f rawvideo -pix_fmt nv12 -s 1920x1080 -i B.nv12 -c:v libx264 -b:v 8M -pix_fmt yuv420p B.mkv
> ffmpeg -i ref.mkv -i A.mkv -lavfi "[0:v][1:v]ssim;[0:v][1:v]psnr" -f null -
> ffmpeg -i ref.mkv -i A.mkv -lavfi "[0:v][1:v]libvmaf" -f null -
> ffmpeg -i ref.mkv -i A.mkv -lavfi "[0:v]crop=64:64:944:508[a];[1:v]crop=64:64:944:508[b];[a][b]psnr" -f null -
> # … then the same three for B.mkv; the edge PSNR is the number a siting change moves.
> ```

### Q4 (in flight, watch item). The cursor-invert work landed in the draw loops but not in the B4 key

While this audit ran, a hardware-cursor path appeared in `gpu.rs`: `DrawnLayer::invert` plus a separate
`invert_pipeline` (a destination-inverting blend, `gpu.rs:683-721`, `:2707-2708`, `:3512-3513`). It is wired
into **every** draw loop — composite, mix overlay, transition scratch, damage tiles, side render, sheet
(`gpu.rs:6169`, `6209`, `6712`, `6816`, `6834`, `6993`) — so B3 tiling is not broken by it, which is the right
call (a destination-dependent blend is safe under a scissor that redraws every layer below).

One gap: `PrefixLayerKey` (`gpu.rs:2488-2536`) records frame identity, size, transform and filters only, and
`matches` (`:2527`) compares exactly those. `invert` is **not** in the key. If a sprite can change its invert
flag while keeping the same frame-buffer identity, a prefix built with the old flag would be a false hit.
**Status: unverified and probably harmless** (the flag comes from the cursor frame, which changes identity
when it changes). The settling experiment is a unit test in the shape of
`static_prefix_invalidates_on_frame_transform_blend_and_filter_changes`: build a prefix with `invert: false`,
then compose the same layers with `invert: true` and assert a miss. Whoever lands the cursor work should add
it; it is not this audit's job to touch their branch.

---

## §Q. Evidence plan for the two quality findings (Q1, Q3)

Both change pixels, both are **needs-proof** under `GPU-BUDGET.md`, and both are gated on the same harness
that already exists in `crates/ferrous-render/src/gpu.rs` (tests) plus the ffmpeg comparison protocol in
`docs/BENCHMARKS.md` (§"SSIM and PSNR", lines 37-44). Written down here so the method is not invented while
the numbers are taken.

**The harness, as it stands**

- `nv12_scale_bench` (ignored): 200 frames of `text_scene(3840,2160,4)` through the real `Nv12Pass`; prints
  **ms/frame** plus the resolved mode. Q1 added the rows `4K -> 720p auto`, `4K -> 720p area`,
  `4K -> 1080p auto` and `4K -> 1080p area` (the 2:1 control), alongside the bicubic/lanczos references.
- `nv12_scale_dump` (ignored, rewritten for Q1): writes the **NV12** streams of both output-scale modes to
  `%TEMP%\ferrous-nv12-scale\{auto,area}\` — `text3_1280x720.nv12` (30 shifted text frames), `moire3_1280x720.nv12`
  (the 1-px line pair), `control2_1920x1080.nv12` (the 2:1 control) — plus the Lanczos-3 CPU reference **Y**
  planes under `reference\`, prints the plane-level numbers (auto-vs-area mean |Δ|, the line-pair Y spread),
  and prints the exact ffmpeg pair to run on the two streams.
- `nv12_chroma_siting_dump` (ignored, added for Q3): writes `%TEMP%\ferrous-nv12-siting\{name}_{w}x{h}.bgra`
  and `.nv12` for the red|black edges (even and odd), the horizontal edge and the red-on-black glyph frame, at
  1080p and 4K, and prints the UV plane against a 2×2-block reference and a top-left-texel reference. The
  `.bgra` file is the ffmpeg input; the `.nv12` is the GPU's output.
- `text_scene` / `text_scene_shifted` (blocky glyphs, 1-4 px strokes), `cpu_scale_luma` (Lanczos-3 reference
  reduce), `ssim` — the exact SSIM implementation the existing scaler test uses, so numbers are comparable.
- `docs/BENCHMARKS.md:37-44`: `ffmpeg -i reference.mkv -i ferrous.mkv -lavfi "[0:v][1:v]ssim;[0:v][1:v]psnr" -f null -`
  and the same with `libvmaf`. Report **both** at the same bitrate, against the lossless source, plus the
  OBS file if it exists.

### Q1 — the default output scaler under-samples below 2:1

> **DONE 2026-12-08: implemented, owner-measured, and the default beyond 2:1.** The rule, the flag, the
> implementation and the measurements are in **Q1's status** (finding §1): 3:1 text Y PSNR against an
> anti-aliased Lanczos-3 reference 20.63 → 30.90 dB, line-pair stdev 109.50 → 36.50, +0.113 ms/frame, the
> 2:1 control bit-identical. `FERROUS_NV12_SCALE=auto` restores the pre-Q1 pixels.

- **Claim to test:** at 2:1 the single bilinear tap *is* the 2×2 box average (correct); at 3:1 and at
  fractional ratios it reads 2×2 of a 3×3+ footprint and aliases; an area/box branch fixes it at a GPU cost.
- **Scenes and ratios (the exact frames):**
  - 3:1, the case that fails: `text_scene(1920,1080,4)` and the 30 moving frames
    `text_scene_shifted(1920,1080,4,dx)` → **640×360**; and `text_scene(3840,2160,4)` → **1280×720**.
  - 2:1, the control that must not move: `text_scene(3840,2160,4)` → **1920×1080** (this is the row
    `nv12_default_output_is_unchanged_by_the_scale_uniforms` pins today).
  - Worst case for aliasing, one extra frame: a 1-px vertical line pair (2 px period) at 1920×1080 → 640×360;
    a correct reduce should turn it into uniform grey, a 2×2 tap keeps moiré.
- **Pass-level:** extend `nv12_scale_dump` to the 3:1 size and to a new `Area` mode; dump the Y plane for
  `Auto` (today's tap), `Area` (new), `Bicubic`, `Lanczos`, plus the Lanczos-3 CPU reference; print
  `ssim(plane, reference)` for each (the existing helper). Acceptance: `Area` > `Auto` by a stated margin at
  3:1, `Auto` unchanged at 2:1.
- **Encoder-level (quality as a viewer sees it):** write the 1080p source BGRA as rawvideo, encode the
  **reference** at the chosen bitrate (`ffmpeg -f rawvideo -pix_fmt bgra -s 1920x1080 -i src.bgra -c:v
  libx264 -crf 16 ref.mkv`), then for each mode take the pass's 360p NV12 output (`nv12_scale_dump` can write
  the raw `.nv12`), encode it at the same bitrate (`h264_nvenc -b:v N`), upscale back to 1080p
  (`scale=1920:1080:flags=bicubic`) and run `ssim`/`libvmaf` against `ref.mkv`. This is the number that
  matters: the pass feeds encoders, not the screen.
- **Cost (taken):** `nv12_scale_bench` ms/frame per mode: 4K→720p **0.296 → 0.409** (+0.113 ms), 4K→1080p
  **0.480 → 0.465** (the control: it resolves to the tap). GPU-BUDGET `needs-proof → proven`; default on.
- **Acceptance in one line:** at 3:1, `Area` VMAF ≥ `Auto` VMAF + 0.005 at the same bitrate, SSIM up, and the
  2:1 control bit-identical; 3D flat in `gpu-probe` when the mode is selected.

### Q3 — NV12 chroma is sampled at the 2×2 block's top-left, contradicting the pass's comment

> **SETTLED 2026-12-08: the claim is wrong. The GPU's chroma is the exact 2×2 block average, the pass's
> comment is correct, and nothing changed.** The measurement table, the ffmpeg agreement, the Y-plane
> identity and the regression pin are in **Q3's status** (finding §1). The plan below is kept as the
> method that settled it; `nv12_chroma_siting_dump` is its implementation.

- **Claim to test:** `fs_uv` samples luma texel `2i` (top-left of each 2×2 block) instead of the block average
  — a ~0.5 luma-pixel chroma shift plus chroma aliasing — while the `Nv12Pass` doc comment says the sample
  "averages the block".
- **Scenes and frames (the exact frames):**
  - 1:1 conversion (no scaling), 1920×1080 even: one frame, left half **pure red** BGRA `[0,0,255,255]`, right
    half **black** (a saturated vertical chroma edge); one frame with the same edge horizontal (top red,
    bottom black); one `text_scene(1920,1080,4)` with the glyphs drawn in red on black (the real-world case).
  - The same three frames again at 3840×2160 (to show the offset is per-block, not per-size).
- **Pass-level:** extend `nv12_scale_dump` to also write the **UV plane** (`Rg8Unorm`, so 2 bytes per 2×2
  block). Produce the ffmpeg reference from the same BGRA:
  `ffmpeg -f rawvideo -pix_fmt bgra -s 1920x1080 -i src.bgra -pix_fmt nv12 ref.nv12`; compare the UV planes:
  **count of differing bytes, max |Δ|, and the Cb/Cr values across the edge** (5 columns either side). Run it
  before and after the 2×2 average; the Y plane must be **byte-identical** (chroma-only change).
- **Encoder-level:** encode a 10 s moving `text_scene_shifted` sequence of each (before/after) at a fixed
  bitrate and run `ssim`/`libvmaf` against the lossless source; crop the red/black edge (`crop=64:64`) and
  compare PSNR there — the fringe width is what should shrink. (**A/B is unnecessary while the code is
  correct**; the exact command pair is in Q3's status for any future siting change.)
- **Acceptance in one line:** UV bytes differing from ffmpeg's conversion fall by ≥ 80 % on the edge frames,
  max |Δ| falls, VMAF is not lower, the Y plane is unchanged; `gpu-probe` 3D/VideoProcessing flat (the fix is
  3 extra taps per *chroma* pixel, a quarter of the pixels).
- **Note:** the fix touches the default path, so it is a product decision: `nv12_default_output_is_unchanged_by_the_scale_uniforms`
  pins today's default and must be re-baselined deliberately, not sidestepped.

---

## 3. Things that look wasteful and must **not** be changed

(In addition to AUDIT-ENCODE §C and the brief's Appendix C.)

1. **The clear in the composite pass when no layer covers the canvas** — required (P3-3's second half).
2. **`compose_pipelined`'s one-frame latency** — it is the mechanism §7.1 rests on; R13 removes the *duplicate
   record*, not the latency.
3. **The read-back `Vec` append loop** (`gpu.rs:6882-6888`) — it avoids zero-filling 8.29 MB first; the
   padded-row branch is only for non-256-aligned widths.
4. **`layer_binds` keyed by `TextureView`** — a view id hash is cheaper than a per-layer bind-group rebuild;
   `gpu.rs:5337-5371` is the intended shape.
5. **Gamma-space blending, `Bgra8Unorm` everywhere, no sRGB views** — §3.2 O2, explicitly not to be "fixed".
6. **The single `record` for the program picture feeding every output** (§7.9) — R1/R13 preserve it; no
   per-output re-render.
7. **`Fx`'s `LoadOp::Load` on the filter target** — the full-screen triangle writes every pixel; the comment
   at `gpufx.rs:615-618` is the reference the other passes should copy (R10).

---

## 4. Phased fix order

Ordered by *measured* payoff per unit of risk, and to keep one branch = one task. Each phase is
independently revertable (`FERROUS_NO_*` style switch where one exists).

**Phase A — remove work with no picture change (GPU-BUDGET no-increase), 1 PR each**

1. **R10** clear removal at the four new sites: `build_prefix`, `record_scratch`, `blit_canvas_to` and
   `Nv12Pass::encode` (numbers in the R10 table). Smallest diff, self-contained, no logic. Gate:
   `render_bench static,encode` + pixel parity on `static`
   (`static_prefix_hit_matches_full_compose_and_cuts_layer_draws`), and the NV12 tests
   (`nv12_default_output_is_unchanged_by_the_scale_uniforms`, `nv12_matches_a_reference_conversion`).
   **The NV12 site is DONE 2026-12-08**: 3.11 MB of dead fill per converted frame at 1080p (12.44 MB at
   4K) removed; `the_nv12_encode_overwrites_every_texel_of_both_planes` is the fill-and-check proof. The
   other four sites are **left alone**: they need a coverage test (P3-3) or the clear *is* the background
   — see R10's status.
2. **R3** stop re-uploading an unchanged luma/matte mask + de-allocate the `luma_map` key. Gate: a luma wipe
   in the shell, `compose GPU ms` flat, the mix parity test. **DONE 2026-12-08** (version identity; `mask
   uploads` counter; `a_transition_mask_is_uploaded_once_per_version`).
3. **R9** VRAM gauge completeness + gate the encoder poll; **R11** make `compose passes` honest. Both are
   measurement, and both are prerequisites for proving A4-A7 cheaply. **BOTH DONE 2026-12-08**: the gauge
   gained `canvas` + `cache` terms (1080p still+B4: 0 → 16.6 MB reported), the duplicated per-frame encoder
   sweep is gone (`encoder polls` 2.00 → 1.00 while encoding), and `compose draws` now separates a
   submission from a pass (a still tile frame reads 1 pass / 0 draws). The poll is *not* gated on
   `gpu_timestamps`, for the reason in R9's status.
4. **R5** reuse the prefix texture across builds; **R6** split the preview pass into size-independent and
   size-dependent halves. **BOTH DONE 2026-12-08** (`prefix reallocations` and `preview pipelines` counters;
   rebuild reuses the texture, resize reallocates once; one preview pipeline for every width).
5. **R4** persistent filter params buffer + cached bind groups (P1-3's deferred half). Keep the
   `FERROUS_NO_FILTER_FUSION=1` reference run green. **DONE 2026-12-08** (one shared buffer, dynamic offsets,
   bind groups cached by texture; `filter resources` counters; 0/0/0 on a steady frame).
6. **R8** scratch-vector reuse in `prepare_mode` and `compose_timed`. **DONE 2026-12-08** for the compositor's
   temporaries (`scratch growths` 0 on a steady frame); the returned per-layer cost vectors and the memo keys
   remain, named in R8's status.

**Phase B — structural, needs its own measurement**

7. **R1** program-ring-only compose gate (mirror `v_ring_only`). ~~Needs the `ring` bench scene first (30
   lines); without it the win is unprovable.~~ **DONE 2026-12-07** — the `ring` scene is in `render_bench`.
8. **R12** (a) `set_scenes` builds outside the lock; (b) then P3-10's per-frame snapshot, folding in the 65
   acquisitions counted above. **(a) DONE 2026-12-08**: the deep compare and the collection clone are outside
   the `scenes` lock (1.31 ms → ≤ 100 ns held at 300×20 scenes; 2.9 µs → ≤ 100 ns at a typical 8×4), with the
   pointer swap + studio reconcile still under it. **(b) open.**
9. **R7** in-place video-settings apply for fps/base size (keep the restart for renderer/adapter changes).
   **DONE 2026-12-08** as the device re-use path (the thread restart remains; the D3D12 device does not).

**Phase C — needs proof under GPU-BUDGET, and a product decision where pixels move**

10. **R2c** the copy instead of the full-screen blit — **DONE 2026-12-07** (the copy *is* the no-clear
    variant: 3D fill 16.58 → 0 MB/frame at 1080p). The per-engine proof is the owner's `gpu-probe` A/B.
    **R2b** (skip a copy when the slot already holds the picture) **DONE 2026-12-08**: per-slot content
    generation + `publication copies / skipped` counters + a D3D11 property test (§R2b).
11. **Q1** an area/shrink branch for the output scaler. VMAF/SSIM at a fixed bitrate.
    **DONE 2026-12-08, default on beyond 2:1** (`Nv12Filter::Area`, `resolve_nv12`, `nv12 filter` counter):
    exact per-texel box coverage; 2:1-and-below byte-identical between the modes; owner-measured 4K→720p
    line-pair Y stdev 109.50 → 36.50, text Y PSNR vs an anti-aliased Lanczos-3 reference 20.63 → 30.90 dB,
    +0.113 ms/frame, text encode 1427 → 951 KB. `FERROUS_NV12_SCALE=auto` restores the pre-Q1 pixels.
12. **Q3** 2×2 chroma average (with the CPU converter updated in the same PR). VMAF + a visual check.
    **SETTLED 2026-12-08: already implemented, no change.** The GPU's chroma *is* the 2×2 block average,
    byte-identical to a block-average reference (0 bytes differ, max |Δ| 0) and to ffmpeg's BGRA→NV12 on
    hard vertical edges; the audit's "top-left texel" derivation was wrong (it read the block-centre
    sample position as a texel). The Y plane is byte-identical (0 differ). Pinned by
    `nv12_chroma_is_the_2x2_block_average_not_the_top_left_texel`; see Q3's status.
13. **Q2** clamp latitude before the YUV mapping, only if the dump shows out-of-range samples.
14. **R13** the re-prime — **DONE 2026-12-07, option (c)**: `compose_into` keeps the in-flight frame and
    uses the other read-back slot; a one-composition grace keeps multi-compose sequences draining as before.
    The second canvas (a) stays unused; the aux compose still invalidates the program's tiles (A4).

---

## 5. Exact commands to measure each fix

Baseline and after, same machine, same scene list, warm GPU, 10 s settle. The gate is §6 + §7 of the brief,
and GPU-BUDGET §3.5 (any engine or VRAM up at the same fps ⇒ revert).

```powershell
# 0. Sanity: nothing is measured until the tree builds and the suite is green.
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all -- --check

# 1. Render-side counters, per scene (this is the primary instrument for R1-R11).
$env:FERROUS_PERF_LOG = "1"; $env:FERROUS_GPU_STATS = "1"
cargo run --release -p ferrous-engine --example render_bench -- 10 gpu static
cargo run --release -p ferrous-engine --example render_bench -- 10 gpu heavy
cargo run --release -p ferrous-engine --example render_bench -- 10 gpu filters
cargo run --release -p ferrous-engine --example render_bench -- 10 gpu 4k
cargo run --release -p ferrous-engine --example render_bench -- 10 gpu encode
cargo run --release -p ferrous-engine --example render_bench -- 10 gpu studio
# record from the `pipe/frame` line: compose passes, filter passes, nv12 passes, canvas copies,
# readbacks/bgra, work avg/p95, gpu wait avg, and the `GPU stats:` vram split (R9).
#   R2/R10 expect compose passes and canvas copies to be unchanged while compose GPU ms / 3D falls.
#   R4: `filter resources N buffers / M binds / K writes` — `filters` must read buffers 1 (the
#       first frame only) and writes 0..1; a live filtered source still shows one bind per frame
#       (the view changes), a static one 0.
#   R3: `mask uploads` — 0 with no transition, ~1 per wipe (it used to be ~60 per second).
#   R5: `prefix … builds N (M reallocations)` — M is 1 for a run that builds (the first build) and 0 for
#       every rebuild at the same size.
#   R6: `preview pipelines P, preview targets T` — P is 1 per compositor whatever the width; T grows by
#       one per preview size (`static`/`studio` rows).
#   R8: `scratch growths G` — G is the sum of first-frame warm-ups over the run; it must not keep growing
#       with the frame count (a steady scene adds 0 per frame).
#   R2b: `publication copies N, skipped M` — a still scene fills each ring slot once and then skips;
#       a changing scene reads M = 0 and N = the publication rate (== `canvas copies`).
#   R9: `vram N MB (encoder / nv12 / spare) + canvas C MB, cache K MB` — the total now includes the
#       compositor's own canvas targets and the prefix/filter caches. `static` (B4 on) must read
#       `canvas` = one canvas (+ a preview if the row asks for one) and `cache` = one canvas (+ the
#       filter pool on the `filters` row). Compare with Task Manager's per-process GPU memory: the
#       gap is now only live source textures + LUTs + driver overhead, not whole canvases.
#       `encoder polls P` — 1.00/frame, not 2.00 (R9 removed the tick's duplicate sweep).
#   R11: `compose passes X (Y draws)` — X is submissions (baselines unchanged); Y counts the ones that
#       began a pass. A still tile frame reads `1.00 (0.00 draws)`; a transition reads 3 passes / 3 draws.
#   R10 (the NV12 site): no counter moves — the clear was not a pass. `nv12 passes/frame` is unchanged;
#       the removed work is 3.11 MB of fill per converted frame at 1080p. Evidence is the fill-and-check
#       test plus `gpu-probe` on the `encode` row (engtype_3D fill lower, frame time/VRAM flat).
#   Q1: `nv12 filter <name>` - the output-scale mode the pass resolved to (`area` beyond 2:1 by
#       default, `bilinear` at or below 2:1; `FERROUS_NV12_SCALE=auto` restores the tap everywhere).
#       One `NV12 scale: ...` log line per (re)built pass says the same thing.

# 2. The budget gate (all six scenes, pass/copy/read-back counters vs baseline, damage %).
pwsh -File tools/pipeline-budget.ps1

# 3. Per-engine GPU attribution, four states (idle off/on, active, encoding) — the GPU-BUDGET instrument.
pwsh -File tools/gpu-probe.ps1 -Launch

# 4. Projector / multiview rows (R13's aux-compose mechanism, and R1's "ring is the sole consumer").
pwsh -File tools/pipeline-budget.ps1 -Projectors

# 5. R1 + R2: the `ring` scene (landed 2026-12-07). It enables the **Program** target at
#    FERROUS_BENCH_RING_FPS (default 30) on the 60 fps loop, holds one consumer, and turns the CPU
#    preview off — so the ring is the program picture's only consumer. A/B the rate:
$env:FERROUS_BENCH_RING_FPS = "60"; cargo run --release -p ferrous-engine --example render_bench -- 10 gpu ring
$env:FERROUS_BENCH_RING_FPS = "30"; cargo run --release -p ferrous-engine --example render_bench -- 10 gpu ring
# Acceptance (R1): `compose passes/frame` 1.00 at 60 and 0.50 at 30, `canvas copies/frame` the same in
# both (it follows the publication rate). Before the fix both runs read 1.00 compose.
# Acceptance (R2): `copiesPerFrame.canvas` unchanged, compose GPU ms / `gpu-probe` 3D % lower; the
# four-state `gpu-probe` run is what sanctions the 3D -> Copy move (GPU-BUDGET §3.5).
# Acceptance (R2b): `publication copies N, skipped M` in `pipe/frame`. On the `ring` scene the still
# frames skip after the first RING_SIZE publications (`skipped` climbs, `copies` flat); any scene that
# changes every frame reads `skipped 0` and `copies` = the publication rate (must equal `canvas
# copies/frame`). The byte-level proof is the unit property test, not this row:
#   cargo test -p ferrous-render --lib -- --nocapture a_publication_skips_only

# 6. R13: a second composition on the program compositor while it pipelines. The `ring` row cannot enable
#    one today (it holds the Program ring and turns the CPU preview off, so nothing else composes on that
#    compositor), and no other bench scene has both. The field to add — do not add it without the row's
#    baseline — is, in the `ring` block of `render_bench.rs` after the lease is acquired:
#        if std::env::var_os("FERROUS_BENCH_RING_AUX").is_some_and(|v| v != "0") {
#            // One extra composition on the program compositor every 33 ms (the source projector's
#            // shape), with the program still pipelining: the R13 trigger.
#            engine.watch_source(Some(scenes.current_scene().items[0].id));
#        }
#    Then: FERROUS_BENCH_RING_AUX=1 with the ring at 60 fps — `compose passes/frame` ~2.00 before the fix
#    (1.00 program + 0.50 source view + 0.50 re-primes) and ~1.50 after, and `gpu wait avg` falls with it.
#    No existing row substitutes for it: the `multiview` row only sets the grid, whose sheet composes on its
#    own ring (a side render), so it never hits `pending`.
#    Unit-level pins (available today): `a_second_composition_keeps_the_pipeline_steady`,
#    `two_synchronous_compositions_in_a_row_drop_the_pending_frame`, and the ignored
#    `a_second_composition_reprimed_the_pipeline_before_r13` (2 passes; run with `--ignored` on a
#    pre-fix build).

# 7. R7: does a settings change rebuild the device? (Landed 2026-12-08: it must not, except for
#    `renderer` and `gpu_preview`.) Change only fps or the canvas size in the Video settings and read
#    the normal log:
#      "render thread on device serial N"
#      "render thread stopped on device serial N (device handed to the next loop)"
#      "GPU compositor re-initialised on its device (serial N)"
#    The serial must be the SAME across the change (`GPU compositor on <adapter>` appears once per
#    process). A `renderer` (GPU<->CPU) or `gpu_preview` change must produce a NEW serial, and the
#    "GPU compositor on ..." line appears again.
#    (FERROUS_STARTUP_LOG is app/src/startup.rs only — it times the egui shell's launch, not this.)
#
#    R12 (landed 2026-12-08): the scene-rebuild lock hold is a unit instrument, no app needed:
#      cargo test -p ferrous-engine --lib -- --nocapture scene_swap_tests
#    It prints "R12 scene swap: old critical section ... at 300 scenes x 20 items, ... at 8 x 4;
#    new hold median ..., max ...". The render thread's longest frame during a rebuild still needs
#    the app: FERROUS_PERF_LOG=1, 1080p60 stream with a live scene, add/remove a source, read the
#    `frame` and `pipe/frame` work max across the edit (the unit test gives the lock hold that
#    causes it, not the frame).

# 8. R3 / Q2 / Q3: dump the conversion planes instead of eyeballing the screen.
cargo test -p ferrous-render --release --lib -- --ignored --nocapture nv12_scale_dump
cargo test -p ferrous-render --release --lib -- --ignored --nocapture nv12_scale_bench
#    Q1: nv12_scale_dump writes both modes' NV12 streams to %TEMP%\ferrous-nv12-scale\{auto,area}\
#    (text3_1280x720.nv12 = 30 frames, moire3_1280x720.nv12, control2_1920x1080.nv12) and prints the
#    ffmpeg pair at the end. nv12_scale_bench prints both modes' ms/frame at 3:1 and the 2:1 control.
#    The A/B switch is FERROUS_NV12_SCALE=auto (the escape hatch = the pre-Q1 tap; unset is the area
#    default); the counter is `nv12 filter`. The reference\ Y planes are an anti-aliased Lanczos-3
#    reduce (kernel stretched by the ratio), not `cpu_scale_luma(.., 2)` - that one degenerates to the tap.
#    Q3's own instrument (settled 2026-12-08: the GPU is the 2x2 block average, no change):
cargo test -p ferrous-render --release --lib -- --ignored --nocapture nv12_chroma_siting_dump
#    It writes %TEMP%\ferrous-nv12-siting\<name>_<w>x<h>.bgra and .nv12. Compare the GPU's UV plane
#    with ffmpeg's conversion of the same BGRA (BT.709, limited range; swscale and zimg agree):
ffmpeg -y -f rawvideo -pix_fmt bgra -s 1920x1080 -i "%TEMP%\ferrous-nv12-siting\edge_v_odd_1920x1080.bgra" `
  -vf "scale=in_color_matrix=bt709:out_color_matrix=bt709:in_range=pc:out_range=tv:flags=accurate_rnd+full_chroma_int" `
  -pix_fmt nv12 -f rawvideo "%TEMP%\ferrous-nv12-siting\edge_v_odd_1920x1080.ffm.nv12"
#    The Y plane of the same pair must be byte-identical; the UV plane of the odd edge must match on
#    both sides of the edge (it does: 0 differing bytes, both orientations, 1080p and 4K).
#    Pins: nv12_chroma_is_the_2x2_block_average_not_the_top_left_texel (siting) and
#          the_nv12_encode_overwrites_every_texel_of_both_planes (R10's fill-and-check).

# 9. Quality gates for any pixel change (Q1-Q3, R2's blit variants).
cargo test -p ferrous-render
cargo test --workspace
#    plus the SSIM/VMAF protocol in docs/BENCHMARKS.md at a fixed bitrate, before/after, same scene.

# 10. Qt end-to-end after any render change (the ring is the consumer that notices R1/R2/R5/R6).
ui-qt\build\ferrous_qt.exe --verify --verify-dir ui-qt\build\verify
```

A/B switches that already exist and are the fastest way to attribute a number:

| switch | what it turns off | use |
|---|---|---|
| `FERROUS_NO_DAMAGE=1` | B3 tiles (`gpu.rs:3483`) | separate tile cost from full-compose cost (R2, R14) |
| `FERROUS_NO_STATIC_PREFIX=1` | B4 prefix (`gpu.rs:3495`) | prefix hit/build cost, and R5's churn |
| `FERROUS_NO_FILTER_FUSION=1` | B5 fusion (`gpu.rs:3525`) | R4's reference path |
| `FERROUS_COMPOSE_BASE=1` | P0-6 size policy (`engine/lib.rs:4706`) | keep the compose size fixed while measuring |
| `FERROUS_NV12_FUSE=0` | P1-1 fused scale (`engine/lib.rs:4710`) | separate the conversion pass from the scale (Q1/Q3) |
| `FERROUS_NV12_SCALE=auto` | - (output-scale mode) | Q1's escape hatch: the pre-Q1 single tap at every ratio (unset = the area/box default beyond 2:1) |
| `FERROUS_DAMAGE_DEBUG=1` | — (tints damaged tiles) | confirm a scene is tiling at all |
| `FERROUS_PREVIEW_RING_FPS=<n>` | — (ring rate cap) | R1's lever in the shell |

---

## 6. What this audit did not do

- No build, no `cargo check`, no GPU bench, no `ferrous_qt` run — the GPU is held by the owner, and every
  number above is quoted, arithmetic, or marked unmeasured.
- No PIX/GPUView capture, so no per-pass GPU milliseconds were attributed. The pass *counts* are exact
  (code); the *times* are not.
- `ferrous-nvenc` (session pools, `Worker::repeat`, async, session init on the render thread) and
  `ferrous-capture` were not read for this audit; they belong to AUDIT-ENCODE-OUTPUT and the capture work.
  `ferrous-link` was not read.
- No new counters were added, so R4/R8/R12/R9's CPU costs are "unmeasured — needs a counter" by
  construction. R2's fill bytes and R3's upload bytes are arithmetic and do not need one.
- Three items are hypotheses with a named experiment: **Q2** (YUV range), **Q3** (chroma siting), and the
  per-frame cost of **R2's** blit pass. Each states the experiment that settles it; none should be "fixed"
  before that experiment runs.
- The tree was edited concurrently while this was written (see the line-number note at the top). R1, R2, Q1
  and Q3 were re-confirmed against the final read; the rest were read once. If a citation does not land,
  `rg -n` the named symbol — none of the findings depend on the number.

---

## 7. Measurement follow-up (M1): the app's whole GPU cost, including the UI pass

**Status:** landed and measured 2026-12-08. This closes the audit's own blind spot: every number in
sections 1-5 times the *compositor*, and the egui UI pass - the shell's own draw - was outside every
timestamp pair. The dispute with the OS counters (`GPU Engine` per process vs the app) cannot be
settled by compositor pass times alone.

**What the compositor timestamps cover** (`GPU per pass:`): main canvas, vertical canvas, the NV12
conversion passes - all inside `ferrous-render`. **What they did not:** the egui render pass, the
compose submission's copies/restore passes between the timed passes, and the capture/present legs.

**Now measured, in the app's own line** (one line per 5 s, `FERROUS_PERF_LOG=1` or the Stats dock):

```
| gpu busy X.XX ms/s (ui A.AA, compose B.BB, encode C.CC, other D.DD), ts pairs N (ui M)
```

- `ui` - `app/src/gpu_probe.rs`: an `egui_wgpu::CallbackTrait` brackets the `egui_render` pass. The
  start timestamp is written on egui's own command encoder in `prepare` (before the pass), the end
  inside the pass from `paint` on the last layer (`Order::Debug`). The feature set is
  `TIMESTAMP_QUERY | ..._INSIDE_ENCODERS | ..._INSIDE_PASSES`, requested in `app/src/main.rs` only
  when the adapter advertises them; eframe/egui-wgpu are **not** forked. Results are resolved into
  the *other* pair's slot on the next frame (query pairs alternate 0/1, so the pair resolved is never
  the pair being written) and mapped a frame later; two 16-byte read-backs give one sample per UI
  frame in the steady state.
- `compose` - the existing main+vertical pass pairs.
- `encode` - the existing NV12 conversion pass pairs (the conversion, not the NVENC session).
- `other` - a new encoder-level pair around the whole compose submission
  (`TIMESTAMP_QUERY_INSIDE_ENCODERS`; `GPU_PASSES` gained `compose total`). `other = total - compose
  - encode`, so it is measured, not estimated. Devices without the encoder feature fall back to
  `busy = ui + compose + encode`, `other 0`.
- `ts pairs (ui)` - pairs read and how many were the UI probe's: a drop is visible as `ui` below the
  frame count.

Gating: `Engine::report_ui_gpu` is a no-op unless `is_gpu_timestamps` (the existing P1-4 flag), and
the shell mirrors that into `UiGpuProbe::set_collecting`; with collection off there are no timestamp
writes, resolves or reads (`timestamp_collection_is_off_by_default_and_counts_nothing`, extended to
assert the submission pair too). Off by default; no new GPU pass, no new texture.

**Measured** (full method and the OS-counter table in
[`GPU-STRESS.md`](GPU-STRESS.md#follow-up-the-apps-own-gpu-cost-gpu-busy-beside-the-os-counters);
3 scenarios, 30 s each, 5 perf lines per phase):

| scenario | app `gpu busy` | ui | compose | encode | other | OS 3D mean | card |
|---|---|---|---|---|---|---|---|
| idle, preview closed | 0.05 ms/s (0.005 %) | 0.05 | 0 | 0 | 0 | 0.14 % | 9.72 % |
| preview open, static | 1.71 ms/s (0.17 %) | 0.05 | 1.48 | 0 | 0.18 | 8.05 % | 13.24 % |
| preview open, live capture | 3.12 ms/s (0.31 %) | 1.38 | 1.55 | 0 | 0.19 | 13.51 % | 14.31 % |

Cross-checks that the numbers are real and not an instrument artefact:

- the compose term equals `GPU per pass` (0.05 ms/pass) x the pipe counter (0.50 passes/frame at
  60 engine fps = 30/s) = ~1.5 ms/s, independently of the submission pair;
- the UI term is 1.38 ms/s at 30 UI frames/s = 46 µs per pass, and 48 µs per pass at the static
  preview's ~1 redraw/s - a per-pass cost, not a constant;
- `ui` pairs equal the UI frame count (150/5 s at 30.2 redraws/s): no dropped read;
- `ts pairs` 451/5 s = 60 compose submissions/s + 30 UI frames/s, exactly the expected pairs;
- preview closed: compose/conversion are 0 and `busy` is UI-only, as it must be.

**Verdict on the OS dispute:** the app's own GPU time is **3.1 ms/s (0.3 %)** in the live-preview
scenario where the OS per-process 3D counter reads **13.5 %** (card 14.3 %). The marginal deltas are
4-5x (opening the preview: app +1.66 ms/s, OS +7.91 pp; adding live capture: app +1.41 ms/s, OS
+5.46 pp), with a 0.14-0.33 % OS floor at 0.05 ms/s of app work: the OS counter is a
scheduling/occupancy percentage in 0.2 % steps, not busy milliseconds. **Open legs** (stated, not
measured): the WGC/D3D11 capture path and DWM presentation are outside the app's timestamps, so part
of the residual gap may be real work; the compositor + conversions + UI are fully accounted for.
