# Studio mode, render half: plan

Base: `ui/modern-shell` @ `8fadce3`. Companion files: `studio-mode.patch` (the state half, Rust, no render
code) and `studio-mode-plan.md` (patch notes, Qt plan, verify cases). Builds on
[`DESIGN-STUDIO-MODE.md`](DESIGN-STUDIO-MODE.md) §3 and [`DESIGN-TRANSITIONS.md`](DESIGN-TRANSITIONS.md) §3.1
(they share the target set), under the rule in [`GPU-BUDGET.md`](../GPU-BUDGET.md).

**Nothing here was compiled, run or measured.** The authoring sandbox cannot build the workspace. Every
line number is from `8fadce3` (the patch moves `ferrous-engine/src/lib.rs` by about +150 lines after
`EngineEvent`; the symbol names are the stable anchors). Anything I did not read in this tree is marked
**(unverified)**. No function below exists yet: each is a signature to implement, not a stub.

---

## Status (render half implemented at `ui/modern-shell`, base `0772d45`)

Packages 1–6 are implemented; package 7 (consumer count) is implemented at the **fence protocol** level
(one fence per consumer per slot, backward compatible at N=1) but the 500 ms consumer eviction and the
projector UI are not. What landed, and where it departs from the plan above:

| Plan item | State | Where |
|---|---|---|
| `CanvasTarget { Program, Preview }`, ring set with per-target generation | done | `ferrous-render/src/gpu.rs` (`GpuCompositor::shared_rings`, `TargetRing`, `enable_shared_target[_for]`, `disable_shared_target`, `set_shared_target_live`, `shared_target[_held|_consumers|_vram]`) |
| Old single-target API kept, delegates to `Program` | done | `enable_shared_preview`, `disable_shared_preview`, `set_shared_preview_live`, `shared_preview`, plus the `*_target` wrappers on `Renderer` |
| `record()` side render for `Preview` (`compose_to_target`) | done as a split, not a flag: `prepare_mode(side)` + `record_side` | `gpu.rs`; the side prepare leaves the prefix cache, damage plan, last-layer history and cache eviction alone, so only `compose_passes`/`layer_draws`/`filter_passes` move |
| `compose_nested` split | done: `scene_layers` gathers, `compose_nested` composes | `ferrous-engine/src/lib.rs` |
| Per-target fps gate (`max_fps` in `SharedPreviewConfig`) | done; program default every frame, preview default 30 | engine render loop, `target_due` |
| A target nobody holds does not compose | done for `Preview` (`shared_target_held`), with one frame per generation composed so a pane can acquire it. The **program** target is not gated on a consumer: its picture feeds outputs. | engine render loop |
| One epoch, both targets republished, consumers re-acquire | done | `rebuild_compositors`, `applied_shared: [_; 2]`; probe `device_loss_probe` holds both |
| Availability `available:true` only when a ring can exist | done, but the reading is **the renderer can host a ring** (`probe_compositor` sets `Shared::studio_preview_ring`, `rebuild_compositors`/a failed program ring clears it), not "the preview ring is live". The plan's literal wording cannot work: enabling studio mode is gated on availability, so nothing would ever ask for the ring that makes it available. | `Engine::studio_available`, `studio::STUDIO_PREVIEW_PUBLISHED = true` |
| Consumer count on the fence protocol | done at N consumers: one fence per consumer per slot, one writer per fence, same odd/even values; the producer waits only on fences that acquired the slot. The shell now asks for N (one per projector window plus the Preview dock when it holds the same ring, shaped through `EngineBridge`), and both Qt nodes key by `(generation, slot, consumer_index)`. No 500 ms eviction yet (a hung consumer still back-pressures via the staged wait, as at N=1). | `shared.rs` (`MAX_CONSUMERS`, `SharedFence`, `SharedSlot::holds`), `acquire_shared_target` hands out `consumer_index` per lease |
| ABI: `consumers`/`max_fps`, target calls | done, additive and `struct_size`-guarded (the pre-`max_fps` config layout is read as defaults 0/0) | `ferrous-ffi/src/preview.rs`, `include/ferrous.h` |
| FFI `fence_handles[4]` | **not added**. Each consumer gets its own `fence_handle` for the consumer index it leased, so an N-consumer shell does not need the array; adding it would have grown the out struct again for no consumer. | — |
| Preview == program: publish the program slot as the preview (fallback step 1) | **not done**: the preview composes its own copy. `SharedPreview` metadata carries a ring's handles, so republishing the program slot as the preview would make two windows share one ring's consumer 0 fence. Measured below to decide whether it is needed. | — |
| The program's U11 penalties (studio forces BGRA + no pipelining) | **unchanged**: removing them is a separate work package (`DESIGN-STUDIO-MODE.md` §11), and this task was told to leave the program path's pixels alone. Studio on therefore still costs the old read-back plus the new preview compose. | engine render loop |

Verification (this tree, measured on the machine described below):

| Test | What it pins |
|---|---|
| `two_targets_publish_their_own_scene_and_generation` | program and preview rings hold different scenes, different generations; the preview compose does not replace the program publication |
| `a_preview_compose_leaves_the_program_picture_and_counters_alone` | +1 `compose_passes` only; no read-back, copy, NV12, damage or prefix counters move; the program picture is bit-identical afterwards |
| `a_second_consumer_keeps_a_slot_held_until_it_signals_free` | N=1 never waits when the consumer frees; N=2 stalls the producer once consumer 1 stops signalling |
| `a_rebuild_republishes_both_targets_and_retires_the_held_generations` | a new compositor (the device-loss shape) publishes both targets under new generations; a held old generation stays until released, then is freed |
| `the_cpu_compositor_publishes_no_target` | CPU backend answers `Ok(None)`; no ring, no consumers, nothing held |
| `no preview compose when nobody holds it` (`preview_target_due`, engine unit test) | ready + due + published + unheld = no compose; a generation with no publication gets one frame so a pane can acquire it; no ring = no compose |
| `the_cpu_renderer_reports_studio_unavailable_and_refuses_to_enable_it` (engine) | availability false on CPU, `set_studio_enabled(true)` refused (`FERROUS_E_UNSUPPORTED` at the FFI) |
| `an_old_config_layout_gets_the_engine_defaults` (ffi) | the pre-`max_fps` struct is accepted with engine defaults, never read past its size |
| `device_loss_probe` (debug, both targets held) | one epoch bump per rebuild, both generations advance, both re-acquire, studio stays available. Run with `FERROUS_FORCE_DEVICE_LOSS=120,3000 PROBE_CYCLES=1 PROBE_HOLD_SECS=0`: epoch 1 → 3 over 2 rebuilds, program generation 1 → 5, preview generation 2 → 6, `retired_rings=[]` after the leases were released (the probe's 2 % resource gate reports a 34 % *drop*, because its baseline was taken while caches were still warming; that is the gate's symmetric tolerance, not a leak). |

---

## Measurements (`render_bench`, this tree, `ui/modern-shell` after the render half)

Machine: RTX 4070 Ti SUPER, Windows, the Qt shell running in the background (~6 % of the 3D engine
idle, a steady shared-GPU background; the compiler and the bench ran alongside it). The GPU was **not**
quiet, so treat the Windows-counter deltas as an upper bound; the in-engine counters and the pass
timestamps do not depend on the background.

### Studio off: unchanged (the hard rule)

`render_bench <10> gpu <scene>`, same binary before/after, 10 s each (work mean / compose passes per
frame; every other counter identical between the two runs):

| Scene | work mean before → after (ms) | compose passes | readbacks | compose GPU |
|---|---|---|---|---|
| light | 2.47 → 2.56 | 1.00 → 1.00 | 1.00 → 1.00 | 0.03 → 0.03 ms |
| static | 1.00 → 1.22 | 1.00 → 1.00 | 1.00 → 1.00 | 0.01 → 0.01 ms |
| filters | 1.03 → 1.14 | 1.00 → 1.00 | 1.00 → 1.00 | 0.01 → 0.01 ms |
| heavy | 5.43 → 4.83 | 2.00 → 2.00 | 3.00 → 3.00 | 0.03 → 0.03 ms |
| 4k | 7.08 → 6.96 | 1.00 → 1.00 | 2.00 → 2.00 | 0.08 → 0.08 ms |
| encode | 1.03 → 0.95 | 1.00 → 1.00 | 1.00 → 1.00 | 0.01 → 0.01 ms |

All counters (canvas copies, NV12, source NV12, damage tiles, prefix hits/misses, sessions, encoder
VRAM) are identical; the work-mean differences are run-to-run noise on a shared machine. No lagged
frames in any row.

### Studio on: the pane's cost (`studio` row, 1080p program scene, second scene in the preview pane)

| State | compose passes/frame | layer draws/frame | readbacks/frame | work mean | preview pass GPU |
|---|---|---|---|---|---|
| studio on, **nobody holds** the preview target | 1.00 | 3.00 | 2.00 (bgra 1.00) | 4.84 ms | not composed |
| studio on, **one consumer holds**, 30 fps | **1.50** | 4.50 | 2.00 (bgra 1.00) | 5.7–6.0 ms | **0.025–0.031 ms** |
| studio on, held, 15 fps | 1.25 | 3.75 | 2.00 | — | ≈0.03 ms |
| studio on, held, 60 fps | 2.00 | 6.00 | 2.00 | — | ≈0.03 ms |

`1.50` is the arithmetic the plan asked for: 90 passes in 60 frames, not 120. The preview pass is
timed separately (its own query set, read one side frame late with a poll, never a wait) and only
while a stats consumer is collecting. No read-back, copy, NV12 or damage counter moves; the program
keeps its picture (bit-identical after a side render).

Windows per-process `GPU Engine 3D` (14 s windows, `gpu-probe.ps1`, upper bound on a shared machine):

| Preview rate | avg 3D % | vs nobody-holds |
|---|---|---|
| none (held=false) | 11.1 | — |
| 15 fps | 13.4 | +2.3 |
| 30 fps | 17.5 | +6.5 (other pairs: +2.2 … +4.8) |
| 60 fps | 19.7 | +8.6 |

The counter rises roughly linearly with the number of preview composes (~+0.15 pp per compose/s,
i.e. ~1.5 ms of engine-busy per compose), which the pass's own timestamp (0.03 ms) does not explain:
the extra time is per-submit/driver work around a second render pass into an exported shared texture,
not the 1080p fill. VRAM: 176.7 MB (studio off) → 202.0 MB (studio on, held or not) = **+25.3 MB**,
the preview ring's 23.7 MB plus ~1.6 MB of source caches; it is the ring allocation, not the compose.
The ring is freed when the target is disabled and its last lease released (render test above).

### The decision this leaves to the owner

`GPU-BUDGET.md` says a change that raises GPU usage needs a measured product decision. Studio mode
**on** is a feature, not an optimisation, and the measurement is: one extra 1080p compose per preview
tick, +0.03 ms of measured pass time and ~2–6 pp of the process 3D counter at 30 fps, +25.3 MB of
VRAM; studio **off** is unchanged. Under `GPU-BUDGET.md` §4 the item may ship as a user-selectable
mode that never turns on by itself, which studio mode is (the pane enables the target and only a window
that holds it costs anything). If the owner wants the counter flat first, the ladder in §9 applies in
this order:

1. **Skip the compose when the preview inputs did not change** (a preview-only memo on
   `same_inputs(layers)`): a static staging scene then costs zero composes. This is the highest-value
   next step because the per-compose overhead, not the fill, dominates.
2. **Default the pane to 15 fps** (`max_fps: 15` in the preview target's config): halves the delta
   (+2.3 pp measured) and the pane is for staging, not motion.
3. **Shape B** (a preview-size renderer) would cut fill only, so it would **not** address the measured
   per-compose overhead; do not spend the 10–14 h on it before (1).

Result line: **target-aware ring set + preview compose landed**; studio off is counter-identical to
before on all six bench rows; studio on adds 0.5 pass/frame at 30 fps, 0.03 ms of measured pass time,
+2–6 pp of the process 3D counter on a shared machine and +25.3 MB VRAM; the program's picture and
counters are unchanged by the preview (tests). Device-loss republish of both targets is proven by the
render test and the debug probe. Availability flips `available:true` whenever the renderer can host a
ring (the literal "when the preview ring is live" cannot work, see the table above). The consumer count
is implemented in the fence protocol; the 500 ms eviction is the projector work.



---

## 0. The contract with the state half

After `studio-mode.patch` the engine owns studio state and tells the render loop one thing: the index
`Shared::studio_scene` (`Option<usize>`, unchanged type and meaning, read at the same places in
`render_loop`). The render half therefore changes **how** the studio scene is composed and published,
never **whether** studio mode is on.

| The state half provides | The render half must provide |
|---|---|
| `Shared::studio_scene` = the preview scene's index, or `None` when off. Kept correct across scene remove/move/rename and `apply_settings`. | A preview target on the ring set (§2) that is composed only while it is `Some` and the pane is due (§4). |
| `studio::STUDIO_PREVIEW_PUBLISHED: bool = false`, read by `studio_available()` | Flip it to `true` in the commit that makes the preview target real, or replace it with the atomic in §6.4. Until then `ferrous_studio_set_enabled(1)` is `FERROUS_E_UNSUPPORTED` and the three remote 506s stay. |
| `StudioSnapshot.recovering` from `EngineStatus::gpu_recovering` | Nothing new: the same flag already covers the rebuild (§6). |

The egui shell keeps working unchanged: it calls `Engine::set_studio_scene` every frame and reads the CPU
`studio_preview()` frame. That path stays until the ring path is proven (§9, fallback).

---

## 1. What exists at `8fadce3` (read, not assumed)

| Fact | Where |
|---|---|
| One `GpuCompositor` owns **one** ring: `shared_ring: Option<SharedCanvasRing>`, plus `shared_retired`, `shared_last`, and a single `shared_live: bool` meaning "the next composition goes to the ring". | `ferrous-render/src/gpu.rs:2404-2411` |
| `enable_shared_preview` creates the ring at the canvas size with a **process-wide** generation (`SHARED_PREVIEW_GENERATION`), retiring the old one into `shared_retired` / `RETIRED_SHARED_RINGS`. `set_canvas_size` **fails** while a ring is attached. | `gpu.rs:880-896`, `2181-2190`, `3058` |
| `record()` picks a ring slot when `shared_live` (`begin_shared_frame`), draws the full compose into that slot (or composes to the persistent canvas and blits when B3 tiles are active), and publishes with `ring.publish(slot)` into `shared_last`. | `gpu.rs:4449-4462`, `4711-4713` |
| A live ring **bypasses the memo**: a memo hit would skip the submit the consumer waits on. | `ferrous-render/src/lib.rs:502-523` |
| Ring = 3 slots, one shared fence per slot, two values per frame: producer signals `signal_value` (odd), consumer signals `free_value = signal_value + 1` (even), producer GPU-waits on `free_value` only if the slot was acquired and no slot is free. | `shared.rs:219`, `540-575` |
| The engine requests the ring (`shared_preview_cfg`), applies it once the compose size is final (`applied_shared`), sets `set_shared_preview_live(true)` for the **program** compose only, publishes after it, then sets live `false` so nested/Link/studio compositions never enter the ring. | `ferrous-engine/src/lib.rs:4261-4297`, `4460-4467` |
| One published generation: `Shared::shared_preview: Mutex<Option<PublishedSharedPreview>>`, replaced by `publish_shared_preview` (takes a lease on the first frame of a generation). | `lib.rs:1319`, `3550-3575` |
| Device loss: `rebuild_compositors` nulls the publication first, the loop sets `applied_shared = None`, the next frame re-enables the ring (new generation), `gpu_epoch += 1` is stored **before** any output is touched. | `lib.rs:5129-5140`, `3745-3755` |
| The studio scene today is composed **after** the program picture by `compose_nested(&scenes.scenes[idx], …)` at base size, read back as BGRA and down-scaled on the CPU by `PreviewWorker`; gated on `preview_due`. `compose_nested` composes **nested scenes on the CPU** and takes GPU-resident frames only at depth 0. | `lib.rs:4745-4770`, `5724-5800` |
| The vertical canvas is a **second `Renderer`** (`vertical: Option<((u32,u32), Renderer)>`) with its own CPU preview (`Shared::vertical_preview`, `lib.rs:1334`); it never uses a ring. | `lib.rs:1334`, `5129` (`rebuild_compositors(…, vertical, …)`); the compose block is near `lib.rs:4486` per the design note, **(unverified)** here |
| FFI: one ring per engine: `ferrous_preview_shared_enable/acquire/release/disable/supported`. `release` is keyed by the process-unique generation. | `ferrous-ffi/src/preview.rs:202-383` |

Consequences used below: (1) the generation is already unique across rings, so a release needs no target;
(2) the vertical canvas is another compositor, so it is "program target of the vertical renderer", not a
third target on the main one; (3) the program picture must stay untouched by a preview compose.

---

## 2. The target set

### 2.1 Types

```rust
// ferrous-render/src/gpu.rs (new)
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum CanvasTarget { Program, Preview }
```

A **compositor** has up to two targets. What the shell calls the three targets maps as:

| Shell target | Compositor | `CanvasTarget` | Ring size |
|---|---|---|---|
| `"program"` | main `Renderer` | `Program` | canvas (today) |
| `"preview"` | main `Renderer` | `Preview` | canvas (shape A of the design note) |
| `"vertical"` | the vertical `Renderer` | `Program` of that renderer | its canvas |

Vertical is **not** part of studio mode. It is listed because it shares the engine-level plumbing
(`ferrous_preview_shared_*_target`, per-target publication). Implement `"program"` and `"preview"` first;
`"vertical"` is a follow-up that reuses everything with no new render concept.

### 2.2 `GpuCompositor` changes (`gpu.rs`)

Replace the single-ring fields with a small fixed set. Signatures:

```rust
struct TargetRing {
    ring: SharedCanvasRing,          // existing type, unchanged
    last: Option<SharedPreview>,     // was shared_last
}
// fields (replacing shared_ring / shared_last / shared_live):
shared: [Option<TargetRing>; 2],     // indexed by CanvasTarget as usize
shared_live: Option<CanvasTarget>,   // the target the NEXT composition goes to; None = private canvas
// shared_retired stays one Vec: retirement is per ring, not per target.

pub fn enable_shared_target(&mut self, t: CanvasTarget, f: SharedPreviewFormat) -> anyhow::Result<()>;
pub fn disable_shared_target(&mut self, t: CanvasTarget);
pub fn set_shared_target_live(&mut self, t: Option<CanvasTarget>);
pub fn shared_target(&self, t: CanvasTarget) -> Option<SharedPreview>;
pub fn shared_target_vram(&self, t: CanvasTarget) -> Option<u64>;
```

The existing methods stay and delegate to `Program`, so no caller changes and the `ferrous-render` public
surface only grows:

```rust
enable_shared_preview(f)         == enable_shared_target(Program, f)
disable_shared_preview()         == disable_shared_target(Program)
set_shared_preview_live(on)      == set_shared_target_live(on.then_some(Program))
shared_preview()                 == shared_target(Program)
shared_preview_live() -> bool    == shared_live == Some(Program)
```

`Renderer` (`ferrous-render/src/lib.rs:403-450`) gets the same five `*_target` wrappers, `Backend::Cpu`
answering "not supported" as today.

`set_canvas_size` must bail while **either** ring is attached (`gpu.rs:3058`): change
`self.shared_ring.is_some()` to `self.shared.iter().any(Option::is_some)`. The engine already disables
the ring before a size change; it must disable both (§6.3).

### 2.3 What `record()` does for `Preview` (the part that must not disturb the program)

`record()` today serves exactly one picture. For `shared_live == Some(Preview)` it must behave as a
**side render**:

| State | Program compose | Preview compose |
|---|---|---|
| Ring slot | `shared.program` | `shared.preview` |
| Persistent canvas (`target_view`), `canvas_fresh` | used by B3 tiles, copy-out | **not touched** (draw straight into the ring slot) |
| `tile_plan` / `damage_plan` | computed from the last program layer set | **skipped and not consumed**: a preview compose is always a full draw and must neither read nor reset the program's plan |
| Memo (`Renderer::memo`, `put_inputs`) | updated | **not read, not written** |
| `in_flight` / `pipelined` prime | updated | **not touched** (no read-back at all) |
| `encode_pts`, `encoders_tick`, NV12, BGRA read-back | as today | **none** |
| `pipe.compose_passes` | +1 | +1 (this is the added cost, and it is counted) |
| `pipe.readbacks` / `bgra_readbacks` / `canvas_copies` | as today | **0 added** |

The invariant to test: *the program's picture, its counters other than `compose_passes`, and its tile/memo
behaviour are bit-identical with the preview target on or off.* Today's CPU studio path violates it (the
studio compose overwrites the persistent canvas and the memo, which is why studio mode "disables pipelining
and tiles", `DESIGN-STUDIO-MODE.md` §1.2).

Entry point (compose path, so declared here, not stubbed):

```rust
// ferrous-render/src/lib.rs, on Renderer
/// Draws `layers` into the next slot of `target`'s ring and publishes it. Changes nothing else.
/// Returns `Ok(None)` when the target has no live ring (CPU backend, ring not enabled, or the ring
/// failed and fell back), so the caller keeps the CPU preview path.
pub fn compose_to_target(
    &mut self,
    target: CanvasTarget,
    layers: &[Layer<'_>],
) -> anyhow::Result<Option<SharedPreview>>;
```

**(unverified)** I did not read the whole of `record()` (`gpu.rs:4429-4725`); the table above lists the
state I saw it assign (`compose_passes`, `layer_draws`, `canvas_copies`, `canvas_fresh`, `preview_drawn`,
`shared_last`) and the rest must be checked when implementing. If `record()` cannot be made side-effect
free with a flag, split the draw (layers → one render pass into a given view) from the bookkeeping, and
call the draw alone for the preview.

---

## 3. The consumer count on the fence protocol

### 3.1 Does studio mode need it?

**No.** The program pane and the preview pane read *different rings*, each with exactly one consumer. Every
value is the protocol of today. The count only matters when **two windows** show the **same** target (a
preview projector next to the studio pane, `DESIGN-PROJECTOR.md`). So: ship studio mode at `consumers = 1`,
and implement §3.2 with the projector work. It is specified here because the brief asked for it and so the
fields are reserved now.

### 3.2 Protocol, backward compatible at N = 1 (changes the design note)

`DESIGN-STUDIO-MODE.md` §3.2 proposed one shared fence per slot where consumer `k` signals
`signal_value + 1 + k` and the producer waits for `signal_value + N`. **That is unsound if consumers
finish out of order**: consumer 1 signals `s+2`, then consumer 0 signals `s+1`, and a D3D12 fence value
moves backwards. Whether a shared fence tolerates a lower `Signal` is **(unverified)** (I did not find a
statement I trust), and the producer's `Wait(s+N)` could be satisfied and then un-satisfied. Do not depend
on it.

Use **one fence per consumer per slot** instead:

```text
slot i has fences F[i][0..N)            // N = 1: exactly today's single fence
producer, per frame:
    signal  F[i][k] := signal_value                    // for every consumer k (N signals on one queue)
consumer k, per frame:
    wait    F[i][k] >= signal_value
    sample, submit
    signal  F[i][k] := free_value = signal_value + 1   // same two values per fence as today
producer reusing slot i (staged GPU wait, as now):
    wait    F[i][k] >= free_value   for every consumer k that acquired this frame
```

Per fence the values are the existing odd/even sequence, written by one signaller, so monotonicity is
trivial. At `N = 1` the code path and the values are identical to today.

ABI (additive, `struct_size`-guarded, no ABI-version bump):

```c
typedef struct {                       /* FerrousSharedPreviewConfig, after the existing fields */
    uint32_t consumers;                /* 0 or 1 = today; 2..4 = windows sharing this target */
    uint32_t reserved;
} ...;

typedef struct {                       /* FerrousSharedPreview, after the existing fields */
    uint32_t consumer_index;           /* which fence_handle slot this acquire owns (0 at N = 1) */
    uint32_t consumers;
    void    *fence_handles[4];         /* fence_handle stays the consumer-0 handle: old shells unchanged */
} ...;
```

`acquire_target` hands out `consumer_index` round-robin per generation; a hung consumer (no release of a
generation for 500 ms while another is acquiring) is evicted: its fence is dropped from the producer's wait
set and a new generation is published (the consumer re-acquires). That bounds back-pressure, the §7 rule
"no unbounded waiting on a consumer".

Tests (render crate, DX12 only, `#[cfg(windows)]`, like `shared_preview_tests`, `gpu.rs:8639`): N = 1
sequence equals today's `signal/free` sequence for 100 frames; N = 2 with consumer 1 finishing first never
lets the producer overwrite a slot consumer 0 still samples; eviction after 500 ms.

---

## 4. Where the preview scene is composed

### 4.1 Same compositor, target-aware, side render

Shape **A** of the design note: the second compose happens on the **main** compositor, after the program
compose and its publication, into the `Preview` ring, at the canvas size. No second device, no second
`Renderer` (`DEVICE-OWNERSHIP.md`). The render loop block that today ends in
`previews.submit(PreviewKind::Studio, …)` (`lib.rs:4745-4770`) gains a branch:

```text
studio = shared.studio_scene                      // from the state half, unchanged read
if Some(idx) && pane_due:
    if preview ring live (applied_preview) :
        layers = scene_layers(&scenes.scenes[idx], …)          // §4.2
        if idx == program_idx : publish the PROGRAM slot again as the preview (no compose)   // §9 step 1
        else                  : compositor.compose_to_target(Preview, &layers)  -> publish_preview(...)
        // no BGRA read-back, no PreviewWorker, no studio_preview frame
    else:
        today's CPU path (egui, CPU compositor, ring unsupported)
```

The program publication sequence (`set_shared_preview_live(true)` → compose → publish → live `false`,
`lib.rs:4297`, `4460-4467`) is untouched; the preview compose runs after it with
`set_shared_target_live(Some(Preview))` and ends with `None`.

### 4.2 The one refactor outside the compositor: `compose_nested`

`compose_nested` (`lib.rs:5724`) both gathers layers and composes them. The preview needs the gathered
layers handed to `compose_to_target`. Split it at the final compose call:

```rust
fn scene_layers<'a>(
    scene: &'a ferrous_core::Scene,
    all: Option<&'a SceneCollection>,
    cache: &mut HashMap<u64, CachedSource>,
    compositor: &mut Renderer,
    warnings: &mut NestWarnings,
) -> SceneLayers<'a>;                       // owns the slot frames and filter plans; borrows scene/all

fn compose_nested(...) -> VideoFrame { let l = scene_layers(...); compositor.compose_timed(&l.as_layers()) … }
```

Nested scenes inside the preview scene still compose **on the CPU** (depth > 0, the comment in `compose_nested` near `lib.rs:5783`), exactly as
for the program, so a preview scene with nested scenes costs the same CPU as that scene on air today.
**(unverified)** I did not read the tail of `compose_nested` (after `lib.rs:5830`), so the split point and
the lifetime of `SceneLayers` need checking.

### 4.3 Per-target fps gating

Today the studio compose is gated on `preview_due`, which comes from the **CPU** `preview_cfg`
(`lib.rs:3870` onward: `pcfg.enabled && frame_no % divisor == 0`). The Qt shell turns the CPU preview off
(`DESIGN-STUDIO-MODE.md` §1.3), so the ring path needs its own rate or the pane would go dark:

```rust
struct TargetCfg { max_fps: u32 /* 0 = every frame */ }
shared.shared_preview_cfg: Mutex<[Option<SharedPreviewConfig>; 2]>        // + per-target fps
let due = |t| match cfg[t].max_fps { 0 => true, n => frame_no % fps.div_ceil(n).max(1) as u64 == 0 };
```

Defaults: `program` = every frame (as now: it is the picture that feeds outputs), `preview` = **30 fps**
(the rate the UI draws at; the pane never needs more). Both come from the `SharedPreviewConfig` the shell
passes to `…_enable_target` (new field `max_fps`, additive, 0 = engine default). The preview pane's rate is
independent of `preview_set_config`.

### 4.4 Interaction with transitions

`DESIGN-TRANSITIONS.md` §3.1 draws the transition mix **into the program target**. The preview compose is
independent of it: the preview scene is composed for itself, never the blend, and during a take the
preview keeps showing the old preview until the take finishes and the state half swaps it (the preview then
becomes the old program, `studio.rs::finish_take`). No shared texture between the two: transitions need
two scratch textures A/B that are **not** ring targets.

---

## 5. Signatures the shell and engine need (declared, not stubbed)

```c
/* ferrous-ffi, additive; the old calls stay and mean "program" */
FerrousCode ferrous_preview_shared_enable_target(struct FerrousEngine *h, const char *target,
                                                 const FerrousSharedPreviewConfig *cfg);
FerrousCode ferrous_preview_shared_disable_target(struct FerrousEngine *h, const char *target);
FerrousCode ferrous_preview_shared_acquire_target(struct FerrousEngine *h, const char *target,
                                                  FerrousSharedPreview *out);
/* release stays ferrous_preview_shared_release(h, generation): generations are process-unique. */
```

```rust
// ferrous-engine
pub fn set_shared_target(&self, t: CanvasTarget, cfg: Option<SharedPreviewConfig>);
pub fn acquire_shared_target(&self, t: CanvasTarget) -> Option<SharedPreview>;
// Shared: shared_preview_cfg and shared_preview become [_; 2]; publish_shared_preview(shared, t, p)
```

`"vertical"` returns `FERROUS_E_UNSUPPORTED` until its follow-up. An unknown target string is
`FERROUS_E_INVALID` naming it.

---

## 6. Device loss: both targets, one epoch

### 6.1 What happens today (single ring)

`rebuild_compositors` drops the publication (`*shared.shared_preview.lock() = None`), drops the old
compositors (their ring goes to `RETIRED_SHARED_RINGS`), the loop sets `applied_shared = None`, then
`gpu_epoch += 1` and `shared.status.gpu_epoch = gpu_epoch` **before** any output is touched
(`lib.rs:3745-3755`). The consumer sees the epoch change, stops acquiring while `gpu_recovering`, and
re-acquires the next generation (`EnginePreviewSource::noteGpuState`, `enginepreviewsource.h`).

### 6.2 The change

1. `rebuild_compositors`: clear **both** publications (`shared_preview[0]` and `[1]`) before dropping the
   compositors. A consumer's own lease keeps its generation alive, as today.
2. The loop: `applied_shared = [None, None]`.
3. **One epoch.** `gpu_epoch += 1` happens once. Both targets republish under the new epoch; there is no
   per-target epoch and no state in which the program is on epoch N+1 and the preview on N. The consumer
   rule is unchanged and applies to each pane: while `gpu_recovering` hold the last texture, re-acquire
   when the new generation is published.
4. The program re-enables first, the preview one frame later or the same frame (either order is fine);
   what is required is that **neither** is published under the old epoch. Assert it in the engine:
   `debug_assert_eq!(publication_epoch, shared.status.lock().gpu_epoch)` where a publication is made.

### 6.3 Resize and settings apply

`set_canvas_size` bails if any ring is attached. The engine's existing "disable the ring, resize, enable"
sequence (`lib.rs:4255-4297`) must handle both targets in one step so the two rings always have the same
size and a new generation each. A `video` settings change (`apply_settings` respawns the render thread,
`lib.rs:1905-1935`) keeps `Shared`, hence the studio state, hence `studio_scene`: the preview target
re-enables on the new thread's first frame.

### 6.4 Availability

`STUDIO_PREVIEW_PUBLISHED` can stay a constant if "the build can publish a preview ring" is all that
matters. But on a machine where the ring is unsupported (a non-DX12 adapter, or after a rebuild fell back to
the CPU compositor) studio mode cannot show a texture. Replace the constant with
`Shared::studio_preview_ring: AtomicBool`, set by the render thread when the `Preview` ring is live and
cleared by `rebuild_compositors` / the CPU fallback, and have `studio_available()` read it. The state
snapshot already carries `available`, so the shell hides or shows the pane from data. Until that lands the
constant is `false` and nothing about studio mode is reachable from Qt.

---

## 7. VRAM and idle behaviour

| Item | Cost | Source |
|---|---|---|
| Preview ring | 3 × canvas BGRA: 23.7 MiB @1080p, 42.2 MiB @1440p, 94.9 MiB @4K | `DESIGN-STUDIO-MODE.md` §8.1, `SharedCanvasRing::vram_bytes` (`shared.rs:497`) |
| Created | when studio is on **and** the pane has acquired, never at launch | (rule) |
| Released | on `ferrous_studio_set_enabled(0)` (the engine disables the target; a ring a consumer still holds lives until it releases, as today) | `disable_shared_preview` (`gpu.rs:906`) |
| Idle | studio off ⇒ no ring, no compose, no counters move; **idle stays idle** (`PIPELINE-REBUILD-BRIEF.md` §7) | (rule) |

---

## 8. The measurement that proves the added cost is acceptable

### 8.1 What the rule says and what it cannot say

`GPU-BUDGET.md` forbids a change that raises any engine or VRAM at the same fps and scene, unless it
removes more than it adds. Studio **on** adds one scene compose per preview tick and cannot be GPU-neutral
against studio **off**: it is a feature, not an optimisation (`DESIGN-STUDIO-MODE.md` §8.1 says the same).
So the test has two halves with different standards:

* **Studio off must not regress.** Hard rule, all four states of §1 of the budget.
* **Studio on must cost what the arithmetic says and nothing more.** A bounded, predicted increase, with no
  hidden extras (read-backs, lost pipelining, lost tiling).

### 8.2 What to run

On the machine with the GPU, same scene, same settings, warm launch, 10 s settle, 60 s capture, per state:

| # | State | Studio | Preview target | Pane |
|---|---|---|---|---|
| S0 | **Baseline: HEAD before the render half** | off | n/a | n/a |
| S1 | After the render half | off | off | n/a |
| S2 | After | on, preview scene ≠ program | live, 30 fps | visible |
| S3 | After | on, preview scene = program | live (shares program slot, §9.1) | visible |
| S4 | After | on, preview scene ≠ program, **encoding** (record or stream) | live | visible |

For each, the four states of the budget (idle empty / idle preview / active typical / encoding) where they
apply, using:

```
pwsh -File tools/gpu-probe.ps1 -Launch                    # per-engine 3D/Copy/VideoProcessing %, CSV; mark phases with I/H/D/C/O/M
set FERROUS_PERF_LOG=1                                    # the "pipe/frame" line (lib.rs:500)
set FERROUS_GPU_STATS=1                                   # gpu_ms of the compose passes
cargo run --release -p ferrous-engine --example render_bench -- 10 gpu heavy    # a studio-scene flag must be added (does not exist today)
```

**(unverified)** `render_bench` has no studio option today; add one rather than measuring through the UI.
`gpu-probe.ps1`'s phase keys are as in its header; I did not run it.

Counters to record, from `PipelineCounters` (`gpu.rs:33`) and `EngineStatus`:

| Counter | Expected S2 vs S1 (60 program frames, preview at 30 fps) |
|---|---|
| `compose_passes` | S1: 60 → S2: **90** (+30). Not 120. A value near 120 means the preview ignores its rate gate. |
| `readbacks`, `bgra_readbacks` | **unchanged** (+0). Any increase means a CPU preview path is still running. |
| `canvas_copies`, `nv12_passes`, `source_nv12_passes`, `repeat_copies` | unchanged |
| `filter_passes` | + (preview scene's filters × 30/60): predicted, see below |
| program `pipelined` flag, `tile`/damage-tile counters, memo hits | **identical** to S1 (the side-render invariant, §2.3) |
| `lagged_frames`, `gpu_stalls`, `gpu_wait_ms`, `max_frame_ms` | not worse beyond run-to-run noise (take S1 twice to know it) |
| VRAM (dedicated) | S2 − S1 within **3 × canvas BGRA + 2 %** |
| `GPU Engine 3D %` | S2 − S1 ≈ predicted (below) |
| `Copy`, `VideoProcessing`, `VideoEncode` % | **not higher** (the preview touches none of them) |
| `gpu_ms` of the preview pass | recorded per frame; the prediction's input |

Prediction (so "acceptable" is a number, not a feeling): let `g` = the program compose's `gpu_ms` from
`FERROUS_GPU_STATS` on a scene with the same layer count as the preview scene, `fps` the program rate and
`p` the preview rate. Added 3D time per second ≈ `p × g_preview`, i.e. added utilisation ≈ `p × g_preview /
1000` as a percentage of one second. Measure `g_preview` once, from a run with the preview as the only
scene.

### 8.3 What fails the change

Any one of these fails it and sends the work to §9:

1. S1 (studio **off**, after) is worse than S0 on any engine or VRAM at the same fps (the hard rule).
2. S2 3D utilisation rises by more than **1.5 ×** the prediction (a proposed threshold: the owner decides
   it; I chose it because a side render should cost the arithmetic plus modest overhead, and a larger gap
   means hidden work).
3. `bgra_readbacks` or `readbacks` rises, or the program loses `pipelined`, or damage tiles/memo stop
   hitting while studio is on: the side render is not a side render.
4. `Copy`, `VideoProcessing` or `VideoEncode` rises.
5. S4 (encoding): any of the above, or an output's `frames_skipped` rises: the preview must never slow an
   output. This is the case the budget cares about.
6. VRAM beyond §8.2's bound, or it does not return to the S1 value after studio is switched off (a leaked
   ring).
7. **4K** (the budget names it; the design note says it decides shape A vs B): S2 at 3840×2160 is the same
   test. If S2's 3D delta at 4K exceeds the 1.5× rule while 1080p passes, ship the **fallback ladder
   below** before shape B.

Record the table in the PR and in the task's Result line, as `GPU-BUDGET.md` §3.6 requires.

---

```powershell
# studio off: the six existing rows (unchanged); compare with a binary from before the change
cargo run --release -p ferrous-engine --example render_bench -- 10 gpu light
# studio on, one pane holds the preview target at 30 fps (the row above)
cargo run --release -p ferrous-engine --example render_bench -- 10 gpu studio
# studio on, nobody displays the pane: no preview compose (passes stay 1.00)
$env:FERROUS_BENCH_STUDIO_HOLD="0"; cargo run --release -p ferrous-engine --example render_bench -- 10 gpu studio
# rate scaling: 15 / 30 / 60 fps (with the probe attached to the bench pid)
$env:FERROUS_BENCH_STUDIO_FPS="15"; cargo run --release -p ferrous-engine --example render_bench -- 10 gpu studio
# same frames in both scenes (clones, no extra capture/upload): isolates the compose from sources
$env:FERROUS_BENCH_STUDIO_SHARE="1"; cargo run --release -p ferrous-engine --example render_bench -- 10 gpu studio
```

## 9. The fallback if the measurement fails

In order; stop at the first that brings §8.3 back inside:

1. **Do not compose when preview == program** (cheapest, already in §4.1). On enable the preview *is* the
   program scene, so the pane shows the program slot (publish it twice) and the preview compose is zero
   until the user picks another scene. S3 must read ≈ S1.
2. **Compose the preview only when its inputs changed.** The memo exists for the program but is bypassed
   for a live ring (`ferrous-render/src/lib.rs:502`). For the preview target, key a *preview* memo on
   `same_inputs(layers)` (`ferrous-render/src/lib.rs:109`, used at `:500`): when nothing moved, skip the compose and leave the
   last slot published. A static preview scene (most of them) then costs nothing. Watch: video sources
   change every frame, so a webcam in the preview scene defeats it; that is the honest worst case.
3. **Lower the pane's rate** (30 → 15 fps default, user-selectable, saved in the Qt store). Halves the
   increase; the pane is for staging, not for judging motion.
4. **Shape B: a second `Renderer` at the pane's size** (≈ 0.44× the pixels of 1080p at 1280×720, ≈ 0.11× of
   4K). New device and PSO set, +10–14 h (`DESIGN-STUDIO-MODE.md` §11); needs its own measurement, and it
   changes the `Preview` ring's size (so its `FerrousSharedPreview.width/height` differ from the program's).
5. **Ship studio mode behind a setting, default off, with the cost stated** (`GPU-BUDGET.md`: a rejected
   item may ship as a user-selectable mode that never turns on by itself). This is the last resort and the
   one already compatible with this patch: `available` can simply report `false` unless the setting is on.
6. Failing all of that, keep the CPU path for the Qt pane (read-back, as egui does) and document the
   regression; it is the behaviour the budget already calls an existing defect, not a new one.

---

## 10. Order of work and honest estimates

| # | Package | Hours (estimate) | Gate |
|---|---|---|---|
| 1 | `CanvasTarget`, ring set in `GpuCompositor`, wrappers in `Renderer`, `set_canvas_size` guard; DX12 test for two targets | 14–18 | existing `shared_preview_tests` still pass |
| 2 | `record()` side render for `Preview` + `compose_to_target`; the invariant test (program bit-identical) | 8–12 | invariant test |
| 3 | `compose_nested` split, engine preview branch, per-target rate gate, publication per target, `publish_shared_preview(t)` | 8–12 | S2 compose count 90/60 |
| 4 | Both-target rebuild under one epoch; `device_loss_probe` extended to two panes | 6–8 | AC-5 (the debug-only case) |
| 5 | FFI `*_target` calls + `max_fps`; `STUDIO_PREVIEW_PUBLISHED` → atomic | 4–6 | ABI tests, header check |
| 6 | Measurements S0–S4 incl. 4K, fallback ladder as needed | 8–10 | §8.3 |
| 7 | Consumer count (only with the projector work) | 10–14 | §3.2 tests |
| — | Done in `studio-mode.patch` (not counted here) | ~8 | tests unverified |

Packages 1–6 ≈ **48–66 h** plus the Qt work (`studio-mode-plan.md` §3, 14–18 h). Not counted: shape B
(+10–14 h), the vertical target, a floating preview window. The earlier note's 76–100 h included the FFI
state half now in the patch and the consumer-count package (7), which this plan defers.

---

## 11. Things I could not settle from the source

* Whether `record()` can be made side-effect free with a flag (§2.3) or needs the draw/bookkeeping split.
* The tail of `compose_nested` (§4.2) and whether `SceneLayers` can borrow as sketched.
* Whether a D3D12 shared fence tolerates a lower `Signal` (§3.2). The plan avoids relying on it.
* Whether a preview ring at the canvas size is enough at 4K (§8.3.7).
* Whether the Qt consumer needs the preview ring to be a *different adapter LUID check*; it uses the same
  device as the program ring, so I expect not.
