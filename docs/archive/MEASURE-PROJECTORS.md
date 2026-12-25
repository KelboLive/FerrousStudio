# Measuring projectors: the harness (engine half)

**Status:** measurement harness only. No engine render code was changed for this document. The
projector **targets** (`scene:{name}`, `multiview`), the projector registry and the grid compose are
being implemented elsewhere; the rows below are written so they keep their meaning when that lands.
**Base:** `ui/modern-shell` @ `4349482`.
**Read with:** [`DESIGN-PROJECTOR.md`](DESIGN-PROJECTOR.md) §5/§8, [`GPU-BUDGET.md`](../GPU-BUDGET.md) §3,
[`PLAN-STUDIO-RENDER.md`](PLAN-STUDIO-RENDER.md) §8 (the studio row this copies).

**Nothing in this document is a claim about an unmeasured machine.** The numbers in "Measured on
this machine" were produced by the commands in "Run it" on the machine named there.

---

## 1. What the rows can and cannot express today

| Row | What it runs | Modelled today | When the projector targets land |
|---|---|---|---|
| `light` | the six-scene regression baseline | — | unchanged |
| `projector-idle` | the projector set is **configured** (no window open), no consumer holds a target; **no ring is requested**. Must be counter-identical to `light`. | the flat gate; the config call is reported `unavailable` because `ferrous_projector_set_config` does not exist yet | call the projector config, still hold nothing, still request no ring until a window opens |
| `projector1` | 1 projector on a scene distinct from the program, 30 fps | yes, via the **preview target**: one distinct scene, canvas-size ring, composed only while a consumer holds it. Same compose shape; only the target name differs. | replace `CanvasTarget::Preview` with `scene:{name}` |
| `projector2` | 2 such projectors | **1 of 2**. There is one extra distinct-scene target today (`preview`). The row prints `modeled=1 unavailable=1`; do not read it as the cost of two projectors. | both become `scene:{name}` composes |
| `projector3` | 3 such projectors | **1 of 3**, same reason | all three |
| `multiview` | the grid compose at the projector's rate | **0 of 1**: no grid target or grid compose exists. The row runs the light layout and reports `unavailable=1`; it does not fake a compose. | compose `dest_rect`/`uv` from `ferrous-multiview-ffi`'s geometry JSON |

`projector1/2/3` also carry the **studio stand-in's** program penalties, because the current API
reaches a distinct-scene compose only through `set_studio_scene` + the preview target:
`force_base` (the program composes at the canvas size instead of P0-6's 1280×720) and studio's BGRA
read-back. The real `scene:{name}` target should need neither. Treat the projector rows as an
**upper bound** until the target lands; the idle row is the one that must stay exactly flat.

Per DESIGN-PROJECTOR §3.2/§3.3 the split is deliberate: the engine does not own windows, so the
shell decides when a projector is visible and calls `enable_shared_target_for` + `acquire`. The
engine composes only while a consumer holds the target. The idle row exists to catch a shell or
engine that composes "configured" targets anyway.

---

## 2. Run it

```powershell
# Build the current example once (the gate can also run it through cargo).
cargo build --release -p ferrous-engine --example render_bench

# The full run: the six regression scenes plus every projector row, 10 s x 3 runs.
# This is the table to put in the PR; ~8-9 minutes on the reference machine.
pwsh -NoProfile -File tools/pipeline-budget.ps1 -Projectors `
  -Exe target\release\examples\render_bench.exe `
  -Csv target\projector-rows.csv

# The projector rows only (light is added automatically for the idle gate).
# Good for a quick check while iterating; not the table to quote.
pwsh -NoProfile -File tools/pipeline-budget.ps1 -Projectors `
  -Scenes projector-idle,projector1,projector2,projector3,multiview -Runs 1 -Seconds 5 `
  -Exe target\release\examples\render_bench.exe

# One row directly, if you want the raw bench lines.
target\release\examples\render_bench.exe 10 gpu projector1

# The eager-ring variant: configure the target *and* request its ring, still hold nothing.
# Reported as prewarm=true and deliberately not part of the flat gate (see §5).
$env:FERROUS_BENCH_PROJECTOR_PREWARM = "1"
target\release\examples\render_bench.exe 10 gpu projector-idle
Remove-Item Env:FERROUS_BENCH_PROJECTOR_PREWARM

# Process-level 3D/Copy/VideoProcessing %, dedicated VRAM, frame time and missed frames,
# the four states GPU-BUDGET.md §1 requires. The bench numbers above do not replace this.
pwsh -File tools/gpu-probe.ps1 -Launch
```

Knobs: `FERROUS_BENCH_PROJECTOR_FPS` (default 30) and, for the idle row,
`FERROUS_BENCH_PROJECTOR_COUNT` (default 1). `-Seconds`, `-Runs`, `-Exe`, `-Csv` behave as for the
six-scene gate.

The run adds `light` automatically when `projector-idle` is requested without it: the idle gate is
relative to `light` measured in the **same** invocation, never to a stored number.

---

## 3. What each number means

From the bench's `projectors:` line and the standard output:

| Field | Meaning | Gate |
|---|---|---|
| `projectors: requested=N modeled=M unavailable=U` | how many projectors the row describes and how many the current targets can actually express | `U > 0` means partial model, reported yellow |
| `idle=true` | the set is configured and **nothing is held** | the flat gate |
| `held=true` | a consumer holds the modelled target for the whole run | makes the cost reproducible |
| `ring vram X MB` | 3 × width × height × 4 of the published rings, from the engine's metadata. **Structural allocation size, not process VRAM.** | reported only |
| `preview compose GPU mean/p95/max` | the side render's **own** timestamp, sampled once per published slot (`EngineStatus::preview_gpu_ms`) | reported only |
| `program compose GPU` (the existing `compose GPU` line) | the program pass's timestamp | baseline-gated for the six scenes |
| `compose passes/frame` | one per program compose; +0.5 means a 30 fps side compose on a 60 fps loop | projector-idle: ≤ light + 0.01 |
| `work mean/p95` | render-loop work per frame (sources+compose, previews, housekeeping) | projector-idle: ≤ light × (1 + `-WorkTolerance`) |
| `lagged` | frames the loop could not keep at 60 fps | reported; the gate is on counters, not a timing claim |
| `canvas copies`, `read-backs`, `VP blits` | must not move for a projector: projectors never read back and are not encoder copies | projector-idle: no increase |

"VRAM at 0/1/2/3 projectors" is therefore two numbers: the **ring allocation** the bench prints
(0 / 23.7 / 23.7 / 23.7 MB in the modelled rows — only one distinct-scene ring exists; it becomes
N × 23.7 MB at 1080p when N scene targets land) and the **process dedicated VRAM** from
`gpu-probe.ps1`. Only the second is a measurement of the GPU; the first is arithmetic on the published
size.

---

## 4. The flat gate (`projector-idle` vs `light`)

The gate compares the two rows measured in one invocation:

| Check | Limit |
|---|---|
| work mean | `light × (1 + -WorkTolerance)` (default +20 %) |
| work p95 | same, info only (noisy) |
| program compose GPU mean | `light + -ComposeToleranceMs` (default +0.5 ms) |
| compose passes/frame | `light + 0.01` — one generation-publish frame in a 10 s / 600 frame run is 0.002; six frames is 0.01; a 30 fps compose is +0.5 |
| canvas copies, read-backs, VP blits | `light + -CopyTolerance` (default 0) |

The idle row **requests no ring**. That is not a way to make the test pass: requesting a ring sets
`any_shared_wanted` in `compose_size`, which forces the program compose to the base size even with no
consumer, and reaching a distinct scene through the studio state also turns on its BGRA read-back.
A shell with no projector window open must not request a ring, so the row that models "configured,
nothing displayed" must not either. §5 records the measured difference for the eager variant.

---

## 5. Findings the measurement already made (structural, not GPU claims)

1. **Enabling a target is not free even if nobody holds it.** `compose_size(..., force_base, ...)`
   takes `any_shared_wanted` (`crates/ferrous-engine/src/lib.rs`, the `force_base` list). The
   `prewarm=true` variant of `projector-idle` therefore composes the program at 1920×1080 instead of
   `light`'s 1280×720, and the studio stand-in also raises `readbacks` from 1.00 to 2.00 (bgra 1.00).
   It is flat in **compose passes** (1.00) because an unheld target publishes one frame and stops,
   but not in work. The product rule that follows: enable a projector target when its window opens,
   not when the config is saved.
2. **A program projector should cost zero composes.** DESIGN-PROJECTOR §5 says a projector on the
   program shares the program ring with `consumers = N`; the bench does not model it yet because
   there is no per-projector config call, and it must not be confused with the program preview. When
   the target lands, add it as a variant that holds the program ring: the row must show 0 extra
   composes and 0 extra copies.
3. **The multiview row cannot be modelled by the preview target.** The preview target is one scene
   at canvas size; a grid compose has different sources, a different rate and its own geometry. The
   row reports `unavailable` rather than composing a scene and calling it a grid.
4. **`ring vram` is an allocation, not a measurement.** The ring is created when the target is
   enabled (`enable_shared_target[_for]`), not when a consumer acquires (the render test in
   PLAN-STUDIO-RENDER §7). The chart therefore separates allocation from per-frame cost; process
   VRAM comes from `gpu-probe.ps1`.

---

## 6. The stop condition

The harness does not decide whether projectors are affordable; it produces the number the decision
needs. The rule, per `GPU-BUDGET.md` §2 ("needs proof") and DESIGN-PROJECTOR §5:

> Measure one 1080p preview-target compose at the same rate and scene (`studio`, one consumer held,
> 30 fps) on this machine. Let that cost be `C` (work mean and the process 3D delta per compose).
> If **N projectors raise per-frame work by more than N × `C`** (within the gate's noise), the
> difference is hidden engine work — find it before shipping. If the increase is at or below
> N × `C`, projectors are a **product decision**, not an optimisation: they are a new consumer of
> pictures, must default off, and the table goes in the PR with the `gpu-probe.ps1` rows.

Concretely, the table to record has one column per state (0/1/2/3 projectors + multiview) and these
rows: frame work mean/p95, compose passes/frame, compose GPU ms per target, ring allocation MB,
process dedicated VRAM, 3D/Copy/VideoProcessing %, missed frames, and the six-scene gate result.

---

## 7. Measured on this machine

Machine: `RTX 4070 Ti SUPER` (Dx12), Windows 11 26200, host CPU 7–18 % during the run, driver as
reported by the gate. Command:

```powershell
pwsh -NoProfile -File tools/pipeline-budget.ps1 -Projectors `
  -Exe target\release\examples\render_bench.exe `
  -Csv target\projector-rows.csv
```

Result: **PASS**, 11 scenes, 503 s. The six regression scenes were unchanged against the baseline
(only work mean shown; every pass/copy/read-back/damage counter was identical):

| Scene | Work mean now / base (ms) | compose passes/frame |
|---|---|---|
| light | 2.28 / 2.49 | 1.00 |
| heavy | 4.70 / 5.51 | 2.00 |
| 4k | 6.50 / 7.53 | 1.00 |
| static | 0.79 / 0.98 | 1.00 |
| filters | 0.84 / 1.07 | 1.00 |
| encode | 0.80 / 1.02 | 1.00 |

Projector rows (median of the three runs; `preview GPU` is the sampled side-compose timestamp,
`ring MB` is the structural allocation):

| Row | req/mod/unav | held | work mean | work p95 | compose/f | program GPU | preview GPU | ring MB | lagged |
|---|---|---|---|---|---|---|---|---|---|
| projector-idle | 1 / 0 / 1 | no | **2.21** | 2.45 | **1.00** | 0.02 | n/a | 0.0 | 0 |
| projector1 | 1 / 1 / 0 | yes | 5.04 | 5.88 | 1.50 | 0.02 | 0.026 | 23.7 | 0 |
| projector2 | 2 / 1 / 1 | yes | 5.14 | 6.04 | 1.50 | 0.02 | 0.022 | 23.7 | 0 |
| projector3 | 3 / 1 / 2 | yes | 5.09 | 6.01 | 1.50 | 0.02 | 0.025 | 23.7 | 0 |
| multiview | 1 / 0 / 1 | no | 2.24 | 2.44 | 1.00 | 0.03 | n/a | 0.0 | 0 |

Reading it:

- **The flat gate passes.** `projector-idle` is indistinguishable from `light`: work mean 2.21 vs
  2.28 ms (inside run noise), compose passes 1.00, copies 0.00, read-backs 1.00, lagged 0.
- **A held distinct-scene projector adds 0.50 compose/frame** at 30 fps on the 60 fps loop and
  ~0.025 ms of measured side-pass GPU time. The work-mean rise (≈ +2.8 ms) is **not** the projector
  compose: it is dominated by the stand-in's forced base-size program compose (1280×720 →
  1920×1080) and the studio BGRA read-back (1.00 → 2.00/frame), both of which the real
  `scene:{name}` target should avoid. This is the upper bound, not the expected end state.
- `projector2`/`projector3` are **the same one modelled projector** plus unavailable entries; their
  near-identical rows are the proof that they are not measuring N composes. They exist so the
  command and the table shape are stable when N targets land.
- `multiview` is the light row with `unavailable=1`; it is not a grid measurement.
- The eager variant (`prewarm=true`, measured separately) composes at 1920×1080 with
  `readbacks 2.00 (bgra 1.00)` and one generation publish, then stops: 1.00 compose passes but a
  higher work mean than `light`. That is why it is reported, not gated.

**Not measured here:** process dedicated VRAM, GPU engine 3D/Copy/VideoProcessing %, and missed
frames under load. Those require `pwsh -File tools/gpu-probe.ps1 -Launch` for each state (0/1/2/3
projectors and multiview) on a quiet host; this harness supplies the engine-side rows only.

---

## 8. Acceptance tests from DESIGN-PROJECTOR §8 that this harness does **not** run

The bench cannot take screenshots, cannot probe tile colours, and does not open windows, so these
remain unrun until the Qt half exists:

| Test | Why the bench cannot run it | What the harness does provide |
|---|---|---|
| AC-1 program projector parity | needs a projector window and a screenshot | — |
| AC-2 two displays, one target | needs two windows and a fence-bounded comparison | the program-ring `consumers=N` shape can be measured as 0 extra composes once modelled |
| AC-3 idle and hidden | needs a window minimised/closed at runtime | `projector-idle` (flat gate) covers the "configured, not displayed" half; the eager variant shows why the ring must not be requested early |
| AC-4 multiview geometry | needs a composed grid and pixel probes | `multiview` reports unavailable; the geometry itself is unit-tested in `ferrous-multiview-ffi` |
| AC-5 scene projector | needs a projector window | `projector1` pins the compose shape (1 scene, 30 fps, held) and that the program picture is unchanged |
| AC-6 device loss | needs `FERROUS_FORCE_DEVICE_LOSS` with Windows open | the engine's device-loss republish is covered by the render/engine tests, not this harness |
| AC-7 budget table | **this harness is the engine half of AC-7** | frame work, passes, per-target compose GPU, ring allocation, missed frames; `gpu-probe.ps1` supplies the per-engine % and process VRAM |

---

## 9. What changed in the tree

- `crates/ferrous-engine/examples/render_bench.rs`: the `projector1/2/3`, `projector-idle` and
  `multiview` scenes; the preview-target stand-in for a distinct-scene projector; the side-compose
  GPU sampler; the `projectors:`/`projectors-unavailable:` lines. No engine source changed.
- `tools/pipeline-budget.ps1`: `-Projectors`, the projector row set, parsing of the new lines, the
  flat idle-vs-light gate, the projector table and CSV columns. Projector rows never enter the
  baseline and `-Update` refuses them.
- `docs/GPU-BUDGET.md`, `docs/PIPELINE-BUDGET.md`: pointers to this document.
- `docs/archive/MEASURE-PROJECTORS.md`: this document.
