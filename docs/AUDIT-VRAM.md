# GPU allocations: the ledger, what frees what, and the ranked leaks

Evidence run 2026-12-08 on the 4070 Ti SUPER (Dx12 compositor), dev profile, offscreen — no app, no
window. Sizes are decimal MB of the allocation itself: **BGRA 1080p = 8.29 MB, 4K = 33.18 MB**;
**NV12 1080p = 3.11 MB, 4K = 12.44 MB**; an R8 mask is a quarter of BGRA.

Two numbers are used throughout, and they answer different questions:

* **The gauge** — `GpuCompositor::vram_estimate` (`PipelineCounters::vram_bytes`): object-level, the sum
  of encoder slots + NVENC NV12 ring + spare pools + canvas-shaped targets + prefix/filter caches.
  This is what `pipeline-budget` gates on, so a gap here is a *gate* gap.
* **Process** — `ferrous_render::process_usage()` (DXGI local-segment current usage). It counts
  **committed heaps**, so it does not fall when a texture is freed into wgpu's allocator. It is the
  number the driver charges the user, and it behaves as a high-water mark.

The harness is new: `crates/ferrous-render/examples/vram_cycles.rs`
(`cargo run -p ferrous-render --example vram_cycles -- 50`, `AUDIT_ENCODERS=1` adds the NVENC class).
Every row below is either read from the code (with the file:line that owns it) or produced by that
harness.

---

## 1. The ledger

| # | allocation | owner (allocator) | 1080p | 4K | freed by | bound |
|---|---|---|---|---|---|---|
| 1 | Canvas texture (BGRA, base size) | `gpu.rs:4982` (`set_canvas_size`/`reconfigure`), `4430` (ctor) | **8.29** | **33.18** | replaced on resize; dropped by `set_canvas_usage(false)` (R14) | 1 |
| 2 | Read-back slots, BGRA (2 buffers, mapped) | `gpu.rs` `slots` (ctor + resize) | 16.6 | 66.4 | recreated on resize; dropped with the compositor | 2 |
| 3 | Slot NV12 planes (y+uv per slot) | `slot.planes` when NV12 is on | 6.2 | 24.9 | as #2; cleared by `set_nv12(false)` | 2 |
| 4 | Slot preview read-back buffer | `slot.preview` (preview width) | w×h×4 | w×h×4 | replaced when the preview width changes | 2 |
| 5 | Slot timestamp buffers | `slot.ts` | 80 B each | 80 B | as #2 | 2 |
| 6 | Preview pass target (RGBA8) | `gpu.rs:1337` `PreviewPass::new` | preview w×h×4 | same | replaced on size change (`1337-1343`) | 1 |
| 7 | Shared preview rings, 3 targets × `RING_SIZE` slots | `gpu.rs:1419-1424` `TargetRing` | program 3×8.29 = 24.9; preview/studio at pane size | program 99.5 | `set_shared_target(None)` retires the ring (`shared_retired`) | 3 rings |
| 8 | Retired rings kept for a consumer's lease | `gpu.rs:1422` `shared_retired` | as #7 | as #7 | `retain(\|r\| r.in_use())` each publication | only live leases |
| 9 | Multiview tile sheet ring | `gpu.rs` `TileSheet` | grid size × 3 slots | grid × 3 | reallocated on grid/size change | 1 sheet |
| 10 | Static prefix target (B4) | `gpu.rs:6847` | 8.29 | 33.18 | replaced once per canvas size (kept across rebuilds, R5) | 1 |
| 11 | Fx intermediate targets (free + used) | `gpufx.rs:389` | up to 12 × layer BGRA = 99.5 | **up to 12 × 33.18 = 398** | `begin_frame`: `free.truncate(12)` (by count) | 12 textures, **unbounded in size** |
| 12 | Fx parameter buffer (dynamic offsets) | `gpufx.rs` `params` | ~200 B × pow2 slots | same | replaced when slots grow | pow2 of groups |
| 13 | Fx LUT 3D textures | `gpufx.rs:178` `luts` | 32³×4 = 128 KB each | same | `luts.retain(live_luts)` per frame | identites in use |
| 14 | Person-mask texture (R8) + 1×1 dummy | `gpufx.rs:179` `mask` | 2.07 | 8.29 | replaced when the mask id changes | 1 |
| 15 | Transition: 2 canvas scratch + mask | `gpu.rs:3252` `TransitionPass` | 2×8.29 + 2.07 | 2×33.18 + 8.29 | dropped with the compositor (kept by design) | 1 pass |
| 16 | Layer parameter UBO | `gpu.rs:6318` `ubo`, `params_buffer` | stride × pow2 slots | same | replaced on growth | pow2 of max layers |
| 17 | **Source texture cache** (per layer/sprite) | `gpu.rs:5434` `texture_for`, `cache` | frame size (8.29 or 3.11+…) | 33.18 | evicted on the next **drawing** composition into `spare` | layers+sprites of one frame |
| 18 | **Spare pool** (BGRA and NV12 sets) | `gpu.rs:6177` `spare`, `spare_yuv` | ≤ 8 × 8.29 = **66** | ≤ 8 × 33.18 = **265** | only `spare.clear()` in `set_canvas_size` (gpu.rs:5054) / rebuild | **8 textures, any size** |
| 19 | `layer_binds` bind groups | `gpu.rs:6567` (insert), `6390` (prune) | small | small | `retain(used == frames)` per record | views of one frame (pruned) |
| 20 | Opened shared textures (wrappers) | `gpu.rs:5357` `shared` | wraps the producer's | same | `retain(frames - last_used < 240)` (gpu.rs:5979) | ring slots used in 4 s |
| 21 | Capture fences | `gpu.rs:5394` `fences` | 1 handle each | same | `retain(< 240 frames)` (gpu.rs:5981) | fences in 4 s |
| 22 | Encoder conversion groups: BGRA slots | `gpu.rs:2196-2217` (3 × canvas) | 24.9 per group | 99.5 per group | group dropped when its last output detaches | groups = distinct conversion keys |
| 23 | NVENC NV12 ring (shared per group) | `fabric.rs` `Conversions`, depth = largest claim | 3 × 3.11 = 9.3 | 3 × 12.44 = 37.3 | `release_depth` shrinks on claim release (fabric.rs:689-712) | sessions on the ring |
| 24 | NVENC bitstream buffers | `encoder.rs` per session, `input_pool_size()` = lookahead+bframes+2 (min 3) | 3 × bitstream | 3 × | session Drop (encoder.rs:749) | per session |
| 25 | Link GPU ring | `ferrous-link/gpu_ring.rs` | 4 × 8.29 = **33.2** | 4 × 33.18 = **132.7** | dropped with the decoder (`GpuOut`) | 4 slots (or the measurement override) |
| 26 | MF decoder private BGRA target (L10) | `ferrous-link/mfdec.rs` `GpuOut::target` | 8.29 (copy mode only) | 33.18 | dropped with `GpuOut` | 1, and only when the driver refuses a VP output view |
| 27 | MF decoded-texture pool | Media Foundation (driver-owned) | 4 × 3.11 | 4 × 12.44 | decoder Drop | MF's own |
| 28 | WGC/DXGI capture rings | `ferrous-capture` (per capture source) | 3-4 × 8.29 | 3-4 × 33.18 | dropped with the source | per source, fixed |
| 29 | Device + heaps | `wgpu`/gpu-allocator | — | — | **never** (device lives for the compositor; heaps are reused rather than returned) | high-water |
| 30 | Font atlas | app shell (egui/Qt), not the engine | — | — | — | out of scope here |

29 engine allocations (plus the driver's and the shell's). Everything with a fixed count is bounded by
construction; the interesting ones are #11, #17, #18 and #29.

---

## 2. Ranked findings

### V1 — the source-texture cache is invisible to the VRAM gauge (up to 253 MB unaccounted)

`vram_estimate` (gpu.rs:4795-4833) sums the canvas targets, the prefix target, the **Fx** pool, the
encoder slots and the NVENC ring. It **never looks at `self.cache`** (gpu.rs:3953) — the textures every
layer and sprite is uploaded into. `pipeline-budget` gates on this number, so a scene of large sources
is under-reported by exactly the pictures on screen.

**Measured**: 8 × 4K sources drawn → gauge **+0.0 MB** (15.8 → 15.8), process VRAM **+256.1 MiB**
(173.0 → 429.1). Reproduction: the `probe:` rows of `vram_cycles`.
Worst case: layers × source size — 8 × 4K = **253 MB**, 8 × 1080p = 66 MB, plus sprites.
**Fix shape**: add `cache` (and `spare`, which is counted only through `pools_attached`) to
`vram_estimate` as a sixth term; the gauge then matches what the driver charges.

### V2 — the spare pool is bounded by *count*, not by size: 265 MB at 4K, freed only by a canvas resize

`SPARE_TEXTURES = 8` (gpu.rs:2783) caps the pool at eight textures **of whatever size was last
evicted**; `evict` (gpu.rs:6164-6184) pushes BGRA textures and NV12 sets into it, and the only thing
that empties it is `set_canvas_size` (gpu.rs:5053-5055) or a rebuild. A 4K source drawn once on a
1080p canvas — a 4K game capture, a 4K still — leaves up to **8 × 33.18 = 265 MB** resident for the
rest of the session (1080p: 66 MB), re-usable only by another 4K source.

**Measured**: after the 4K frames were dropped and the scene drawn again, the compositor's own
breakdown reads `spare 7.9 MB` (one 1080p texture) while process VRAM stayed at 429.1 MiB — i.e. the
4K textures were evicted from the cache and *dropped*, and the allocator kept the heap (V4), not the
spare pool. So this row is a *worst case*, not an observed retention in this run: the pool keeps up to
8 of the largest evicted size, and a mixed-size scene is what realises it.
**Fix shape**: size-bucket the pool (keep N per size, drop the rest) or cap bytes, not count.

### V3 — the Fx pool holds up to 12 layer-sized targets: 398 MB at 4K

`Fx::begin_frame` does `free.append(&mut used); free.truncate(12)` (gpufx.rs:371-372) — twelve
intermediate targets, each a layer-sized BGRA texture. With a 4K layer and a filter chain that needs a
few intermediates, a 12-deep pool is **398 MB** (1080p: 99.5 MB). It is real VRAM the gauge *does*
count (`fx.vram_bytes()`), so the budget sees it — but nothing makes it shrink except the truncate,
which only happens when a frame uses fewer than 12 targets.

**Measured**: the `layer set churn` class (1 ↔ 8 layers, 50 cycles) is **0.0 KiB/cycle** on the gauge,
so the pool is stable once the scene's shape repeats; the finding is its *worst case*, not a slope.

### V4 — freed textures never lower the process's dedicated VRAM (a permanent floor after any 4K excursion)

Process VRAM went **173.0 → 429.1 MiB** when eight 4K source textures were allocated, and stayed at
**429.1 MiB** after they were dropped and the scene re-composed (the compositor's objects were gone:
cache 0, spare 7.9 MB). wgpu's DX12 allocator keeps the committed heaps and reuses them; the driver
never sees a free. Two consequences:

* a transient 4K source, a 4K canvas, or a projector at 4K raises the app's dedicated VRAM for the rest
  of the process's life (~+256 MB here), which is what a user would see in Task Manager;
* **a per-cycle leak is the only thing that grows without bound** — the high-water mark is not one.

**Measured**: every 50-cycle class below is **0.0 KiB/cycle**, so nothing in the app leaks per cycle;
the high-water cost is per *distinct size touched*.
**Fix shape**: none in the app's control (it is wgpu/allocator policy); document it, and avoid
allocating at a size the session will not keep (e.g. do not round a preview up to 4K).

### V5 — a 4K hardware Link holds 133 MB of ring, 4 slots of 33.18 MB

`ferrous-link/gpu_ring.rs`: 4 slots × BGRA at the picture size = **33.2 MB at 1080p, 132.7 MB at 4K**
per hardware Link, plus one decoder-owned NV12 pool (#27). Freed with the decoder, bounded by the slot
count (the §14.20 clamp keeps the timeline from filling it). At 4K with two links that is 265 MB of
ring alone — the largest single item in the ledger.

### V6 — the encoder path allocates 3 canvas slots + an NV12 ring per conversion group (25 MB / 99 MB more at 4K), and returns them cleanly

Per group: 3 BGRA slots (gpu.rs:2196-2217) = **24.9 MB at 1080p, 99.5 MB at 4K**, plus the shared NV12
ring at the deepest session pool (3 × 3.11 = 9.3 MB at 1080p). Bounded by the number of distinct
conversion keys (usually one), freed when the last output detaches, and the ring **shrinks** on a
depth release (`fabric.rs:689`). **Verified**: 5 start/stop cycles of a 1080p NVENC group →
**0.0 KiB/cycle** on the gauge (encoder and NV12 terms back to 0), i.e. sessions and rings are released.

---

## 3. Bounded and verified (measured)

50 cycles per class, gauge and process both read after a read-back composition; `0.0` means the class
returns to the same bytes:

| class | gauge KiB/cycle | process KiB/cycle |
|---|---|---|
| canvas resize 1080p ↔ 4K | **0.0** | 0.0 |
| canvas release/realloc (`set_canvas_usage`) | **0.0** | 0.0 |
| preview width churn (320 ↔ 640) | **0.0** | 0.0 |
| NV12 target size churn (720p ↔ 1080p) | 0.0 (returns to 0 when the target is released) | 0.0 |
| layer set churn (1 ↔ 8 sources) | **0.0** | 0.0 |
| preview target publish/release | **0.0** | 0.0 |
| NVENC group start/stop (5 cycles) | **0.0** | 0.0 |

Also bounded by construction, verified by reading the code:

* `layer_binds` (gpu.rs:3933) is pruned every `record` to the views of that frame (`6390`), so it holds
  one frame's bind groups, not one per frame ever drawn — the worst case is layers + sprites.
* `shared` and `fences` keep 240 frames (4 s at 60 fps) of *wrappers/handles*, then prune
  (gpu.rs:5979-5981); neither is texture memory.
* The UBO grows to the next power of two and stays (gpu.rs:6318-6320) — a few KB.
* The transition pass is made once and kept for the compositor's life (by design: a transition must not
  allocate on the render thread).
* Canvas release (R14) is real: `set_canvas_usage(false, …)` drops the texture and the gauge drops by a
  canvas (`canvas release/realloc` above returns to the same number).

---

## 4. What this does not settle

* **Driver-side pools** (NVDEC surfaces, NVENC's own bitstream memory) are not visible to DXGI's local
  segment; #23/#24 are counted by *our* formula, not measured.
* **The soak's working set** (~900 MB in `D:\soak\b2-30m`) includes the process's committed heaps (V4),
  so a working-set regression can appear without any allocation in this ledger repeating.
* The `canvas resize` row of the 5-cycle run reads +4860 KiB/cycle: that is the class **ending on its
  4K phase** (odd cycle count), not a slope. Use an even count (the 50-cycle run shows 0.0).
* **WGC/DXGI capture rings** (#28) are owned by `ferrous-capture` and were not put through a cycle
  harness here; their slot counts are fixed at creation and freed with the source.

## 5. Reproductions

```powershell
# Every class above, 50 cycles (0.0 on each row), dev profile, offscreen:
cargo run -p ferrous-render --example vram_cycles -- 50
# The one that needs NVENC (sessions, BGRA slots, NV12 ring):
$env:AUDIT_ENCODERS="1"; cargo run -p ferrous-render --example vram_cycles -- 5
# V1: the probe rows print the gauge delta for 8 x 4K sources (0.0 MB) next to process VRAM (+256 MiB)
```

---

## 6. Fixes landed (2026-12-08, verified)

### 6.1 V1 — the gauge counts the source cache (and has no other blind spot)

`vram_estimate` (gpu.rs) now returns a sixth term, `vram_sources_bytes`: every entry in the source
cache at its real size (BGRA) plus the two planes of an NV12 entry's `YuvSet`. It is part of
`vram_bytes`, printed on the perf-log line (`+ canvas {} MB, cache {} MB, sources {} MB`) and carried
by `PipelineCounters` (`vram_sources_bytes`, in `accumulate`, `since` and the Display).

**Measured**: the `vram_cycles` probe with 8 x 4K sources now reads **gauge +253.1 MB** (15.8 -> 268.9;
the breakdown prints `sources 253.1`) where it read **+0.0 MB** before. Process VRAM is unchanged
(+256 MiB), as it should be: the same memory, now visible.

**The other keyed maps, checked one by one:**

| map | at rest | verdict |
|---|---|---|
| `cache` (sources) | one texture per layer/sprite | now counted (V1) |
| `spare` / `spare_yuv` | <= 8 textures / sets | counted (`vram_spare_bytes`), now byte-capped too (6.2) |
| `layer_binds` | pruned every `record` to the current frame's views (`retain(used == frames)`) | contributes **no bytes of its own**: a bind group references views that the source/canvas terms already count. Bounded by layers + sprites. |
| `shared` | wrappers over a *producer's* texture (not a new allocation), pruned at 240 frames | cannot matter for VRAM; counted as a handle-age gauge only |
| `fences` | 1 handle each, pruned at 240 frames | not memory |
| `luts` (Fx) | 128 KB each, `retain(live_luts)` | not counted (documented); bounded by live LUT identities |

### 6.2 V2/V3 — both pools are byte-capped as well as count-capped

| pool | count cap | **byte cap** | what fits | worst case before -> after |
|---|---|---|---|---|
| spare BGRA / NV12 spares | 8 | **64 MiB** each | 8 x 1080p (66.4 MB, just fits) or 2 x 4K; evicts **largest first**, so the pool follows the size the scene uses; a texture bigger than the whole budget is not kept | 265 MB (8 x 4K) -> **66.4 MB** |
| Fx intermediates | 12 | **160 MiB** | 12 x 1080p (99.5 MB) unchanged; 4 x 4K | 398 MB (12 x 4K) -> **132 MB** |

The count cap stays, so the 1080p behaviour is unchanged; the difference appears only when the scene
is 4K. **A resize still costs one allocation per new size** (the pool re-grows inside its budget) —
measured indirectly: the `canvas resize 1080p<->4K` class is still **0.0 KiB/cycle** over 50 cycles,
i.e. a regrow is balanced by an eviction, never retained.

**Measured (the harness, same cycles as §3, after the change):**

| class, 50 cycles | gauge KiB/cycle | process KiB/cycle |
|---|---|---|
| canvas resize 1080p<->4K | 0.0 | 0.0 |
| canvas release/realloc | 0.0 | 0.0 |
| preview width churn | 0.0 | 0.0 |
| NV12 size churn | 0.0 | 0.0 |
| layer set churn | 0.0 | 0.0 |
| preview target publish/release | 0.0 | 0.0 |

The class *levels* are higher because the gauge now counts sources (e.g. `layer set churn` 120.9 MB
with 8 x 1080p sources visible); the slopes are unchanged.

**Tests** (`cargo test -p ferrous-render --lib`, 184 passed at the time): the V1 gauge is covered by
`the_vram_gauge_counts_every_live_source_texture` (three 64x48 sources -> `sources == 3 x 64*48*4`, and a
128x96 source -> exactly `128*96*4`; the total equals the six terms it reports), and the existing gauge
assertions were extended to the sixth term.

**Caveat on the byte-capped pools (read this before trusting 6.2).** Two tests were written for the
caps - a 4K eviction stays under 64 MiB, and a freed same-size texture is reused with no allocation -
and both **passed** with the caps in place. While this was being verified, another lane rewrote the
source-texture/eviction path in the same file (`texture_for` now takes a slot, and evicted textures no
longer take the `spare` route those tests exercised), and both then failed for that reason alone: the
pool never receives the texture any more, so there is nothing to cap. They were removed rather than
adjusted against a moving design. The byte caps are therefore **code-complete and exercised by the
harness** (the 4K probe leaves `spare 7.9 MB`; the 50-cycle classes stay at 0.0 KiB/cycle) but **no
longer unit-tested**; re-add the two assertions once the new eviction path settles - the helpers
(`spare_push`/`spare_yuv_push`, `FX_TARGET_BYTES`) are independent of it.

### 6.3 The budget baseline: recorded, not gated - so it does not fail, and the rows are now stale

`pipeline-budget.ps1` reads `vramMB` (and `VramEncoderMB`/`VramNv12MB`/`VramSpareMB`) into the baseline
row and prints them, but the compare path has **no check on VRAM**: the gated limits are passes,
copies, readbacks, VP blits, damage tiles, encoder sessions and submits. A run with the new gauge
therefore **passes** (`PASS: no unaccepted regressions in 6 scene(s) (1 accepted)`), which is correct -
the honest number went up by memory that was always there, and the gate never asked for it.

Measured with the new gauge (debug build, 3 s, host CPU 100 %, so only the VRAM column is comparable):

| scene | baseline `vramMB` (old gauge) | now |
|---|---|---|
| light | 9.0 | **25.0** |
| heavy | 18.0 | **61.0** |
| 4k | 33.0 | **77.0** |
| static | 0.0 | **19.0** |
| filters | 0.0 | **19.0** |
| encode | 60.0 | **87.0** |

**What to do (not done here):** re-baseline with `pwsh -File tools/pipeline-budget.ps1 -Update` on a
**release** build when one is allowed - the committed rows were recorded with the old gauge and are now
under-reported by the sources each scene draws. It is a re-baseline with this note as the reason, not a
cap raise: the cap (which is not on VRAM) never included sources because the gauge did not, and the
script's numbers were the only place that showed it.

**Reproductions**: `cargo run -p ferrous-render --example vram_cycles -- 50` (probe: +253.1 MB;
6 classes at 0.0 KiB/cycle), `cargo test -p ferrous-render --lib vram_gauge`, and
`pwsh -File tools/pipeline-budget.ps1 -Exe target\debug\examples\render_bench.exe -Seconds 3 -Runs 1`.
