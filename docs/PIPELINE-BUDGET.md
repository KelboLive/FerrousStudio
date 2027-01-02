# Pipeline budget: a repeatable render gate

**Status:** active gate for D8 / P2-4.
**Written:** 2026-12-03. **All six scenes measured:** 2026-12-04. **Re-baselined:** 2026-12-09 (`7ba60cc`,
release build, VRAM under the current `sources` gauge).
**Companion to:** [`PIPELINE-REBUILD-BRIEF.md`](archive/PIPELINE-REBUILD-BRIEF.md) (P2-4) and
[`GPU-BUDGET.md`](GPU-BUDGET.md).

`tools/pipeline-budget.ps1` runs the existing `render_bench` on the GPU, parses the per-frame
work times and `PipelineCounters`, and compares them with a machine-specific baseline. It is the
repeatable version of the D8 measurement: a change that adds a pass, a copy or a readback fails
with exit code 2; a work-time or compose-ms regression fails on a quiet host instead of being
argued about in review.

The gate covers all six `render_bench` scenes: `light`, `heavy`, `4k`, `static`, `filters` and
`encode`. The last three close the coverage gaps that the original three left open (B4 static
prefix, B3 damage tiles, GPU filters and a real in-process NVENC session). The committed baseline
now has measured rows for all six: `static`, `filters` and `encode` were recorded on 2026-12-04 on a
quiet host (see "Pending scenes and the scene-list guard" for the history and "Baseline values" for
the numbers).

It is a **local/manual** gate. Do not wire it into CI: it needs a real GPU, a quiet desktop and
several minutes of wall clock. No CI job should start GPU work.

---

## Run it

```powershell
# Compare the current build with the committed baseline (six scenes; 10 s each).
pwsh -File tools/pipeline-budget.ps1

# Validate the configuration and baseline, print the bench plan, run nothing.
pwsh -File tools/pipeline-budget.ps1 -DryRun -Scenes light

# Usage and scene descriptions.
pwsh -File tools/pipeline-budget.ps1 -Help

# A quieter, longer sample; useful when you suspect a small change.
pwsh -File tools/pipeline-budget.ps1 -Seconds 30

# Just one recorded scene, and keep the parsed rows for a spreadsheet.
pwsh -File tools/pipeline-budget.ps1 -Scenes heavy -Csv .\pipeline-heavy.csv

# One measurement per scene (faster, noisier); useful only on a quiet host.
pwsh -File tools/pipeline-budget.ps1 -Runs 1

# Re-measure and replace the baseline (see "Updating the baseline" first).
pwsh -File tools/pipeline-budget.ps1 -Update

# If the workspace is mid-build, run the already-built current example directly.
pwsh -File tools/pipeline-budget.ps1 -Exe target\release\examples\render_bench.exe

# Projector feature rows plus the six-scene regression check (see below).
pwsh -File tools/pipeline-budget.ps1 -Projectors

# Just the projector rows, faster (light is added automatically for the idle gate).
pwsh -File tools/pipeline-budget.ps1 -Projectors -Scenes projector-idle,projector1 -Runs 1
```

### Projector rows

`-Projectors` adds `projector-idle`, `projector1`, `projector2`, `projector3` and `multiview` to the
run. Without `-Scenes` the six existing scenes still run and are still gated against the baseline;
an explicit `-Scenes` list replaces the selection. Projector rows are **feature measurements**: they
are never written by `-Update` and they are not compared with the baseline. The one projector gate
is `projector-idle` against `light` measured in the same invocation — per-frame work, compose
passes, copies and read-backs must not move (one generation-publish frame is allowed).

`projector1/2/3` report `modeled`/`unavailable`: `scene:{name}` targets do not exist yet, so only the
first distinct-scene projector can be modelled (via the preview target) and the rest are reported as
unavailable rather than faked. `multiview` reports `unavailable`. Read
[`MEASURE-PROJECTORS.md`](archive/MEASURE-PROJECTORS.md) for what each number means and the stop condition.

The default command is `cargo run --release -p ferrous-engine --example render_bench -- 10 gpu
<scene>` for each scene. `-Exe` only changes how the binary is started; it does not bypass the
comparison. `-DryRun` checks the tool/configuration, the baseline JSON, the scene coverage and the
GPU/driver check, prints the exact command for every scene, and exits 0 without starting the bench
or writing a baseline. `-DryRun -Update` shows which scenes would be rewritten and still writes
nothing.

Each scene is measured **three times** and the median work mean is kept. That is deliberate: a
single run on a shared desktop can be 50–100 % slower for a few seconds, and a median removes the
spike without making the baseline optimistic. A six-scene run is therefore roughly 4 m 40 s
(`-Seconds 10`, three runs per scene, ~15 s per run including warm-up; the `encode` scene also
starts and finalises a recording). `-Runs 1` is about 1 m 30 s but is only trustworthy on an
otherwise idle machine. A cold `cargo` build is additional.

The bench process runs at `-PriorityClass High` by default. The baseline records this, so do not
compare a `Normal`-priority run with a `High`-priority baseline. If the host CPU is above
`-MaxCpuLoad` (default 25 %), the script reports the work/compose timing checks as `n/a` for that
scene and still gates every structural counter. This prevents other builds, a game or a second
bench from producing a false regression; regenerate a timing baseline only on a quiet host.

### Exit codes

| Code | Meaning |
|---|---|
| `0` | Clean, or the baseline was updated successfully, or the only failures were **accepted trades** (see below). |
| `2` | At least one **unaccepted** regression against the baseline. |
| `1` | Tool/configuration error: bench failed, baseline missing/invalid, a pending or unrecorded scene, wrong GPU/driver, timeout, or an invalid `accepted` entry. |

### Accepted trades

A change can be a deliberate, measured improvement that still adds a pass (or a copy). The gate
cannot express "this one increase is the product decision" by lowering the baseline, so the baseline
may carry an **`accepted`** list; each entry excuses **one** currently-failing gated check of one
scene, and only up to a cap:

```json
"accepted": [
  {
    "scene": "heavy",
    "metric": "nv12PassesPerFrame",
    "max": 2,
    "reason": "L3: scaled JPEG Link is converted on the GPU instead of a BGRA read-back",
    "doc": "docs/GPU-BUDGET.md#2"
  }
]
```

The rules are strict, and they are validated **before** any comparison (a bad entry is exit `1`, not
a silently ignored entry):

- `scene` must be a recorded baseline scene (projector rows are feature measurements and are not
  eligible), and `metric` must be one of the gated camelCase keys the script knows
  (`workMeanMs`, `composeGpuMeanMs`, `composePassesPerFrame`, `filterPassesPerFrame`,
  `nv12PassesPerFrame`, `sourceNv12PassesPerFrame`, `canvasCopiesPerFrame`,
  `encoderSlotCopiesPerFrame`, `repeatCopiesPerFrame`, `readbacksPerFrame`, `vpBlitsPerFrame`,
  `damageTilesPercent`, `encoderSessions`, `encodeSubmitsPerFrame`, `vramMB`). A typo in either is
  an error.
- `reason` must be non-empty; `doc` must point at a file under `docs/` that exists **and contains the
  exact marker** `pipeline-budget:accepts <scene>/<metric>` — the checkable claim that the cited
  document really states this trade. The `#2` anchor is for humans.
- `max` caps the **measured** value: above it the check is still a regression (`REGRESSION (above
  accepted cap)`). An accepted entry never disables a check, and a failing check with no entry still
  fails as before. Two entries for the same scene+metric are an error.
- `-Update` **preserves** the list (and validates it against the scene list being written); accepted
  trades are a document, not a measurement, and are never rewritten from a run.

Reporting: the row reads `accepted (GPU-BUDGET §2: L3)` instead of `REGRESSION`, a separate
`ACCEPTED (n):` section lists each one with its cap, reason and doc, and the run exits `0` when every
failure is accepted (`PASS: no unaccepted regressions in N scene(s) (1 accepted)`). Accepted entries
that were not needed are reported as a hint (not a failure). `tools/evidence.ps1` records the same
list in its budget artefact (`budget/accepted.json`), puts it in the stage note, and shows the
scene's row as `PASS (accepted: <metric>)` — an accepted trade is a **PASS** in the evidence summary,
not a WARN.

The first entry is L3 (`docs/GPU-BUDGET.md` §2): a scaled or 4:4:4 Program JPEG Link is converted on
the GPU instead of a BGRA read-back, so `heavy` gains two NV12 passes and loses a 8.29 MB/frame
read-back (sender CPU −87 %, `render_bench` process CPU −70 %, picture better).

**A VRAM trade uses the same list - no separate field.** `vramMB` is a gated metric now, so the
recipe is exactly the L3 one, with the marker in the document that argues the trade:

```json
{ "scene": "4k", "metric": "vramMB", "max": 120, "reason": "B7: ...", "doc": "docs/GPU-BUDGET.md#..." }
```

and `pipeline-budget:accepts 4k/vramMB` in that document. The cap is the measured MB (the check
still fails above it), so an accepted VRAM budget cannot grow silently either.

---

## What is measured

The script reads the `render_bench` result line, the `compose GPU` line and the `pipe/frame` line.
It stores the per-scene values in the baseline; `-Csv` writes the same rows.

| Metric | Where it comes from | Gate |
|---|---|---|
| `workMs.mean` | Render-loop work per frame (sources+compose, vertical, outputs, Link, previews, housekeeping) | +20 % vs baseline |
| `workMs.p95`, `p99`, `max` | Tail of the same distribution | Info only (noisy) |
| `composeGpuMs.mean` | GPU timestamp for the compose pass only | Baseline + 0.5 ms |
| `pipe.composePasses`, `filterPasses`, `nv12Passes`, `sourceNv12Passes` | Render passes per frame | No increase |
| `pipe.canvasCopies` | Canvas → encoder slot copies per frame | No increase |
| `pipe.slotCopies` | Encoder slot copies per frame (the `encode` scene's defining copy) | No increase |
| `pipe.repeatCopies` | NVENC repeat-frame `CopyResource`s per frame | No increase |
| `pipe.readbacks` | CPU picture readbacks per frame | No increase |
| `pipe.vpBlits` | `VideoProcessorBlt` calls per frame | No increase |
| `pipe.damageTilesPercent` | Damaged tiles redrawn as a share of canvas tiles | +5 percentage points, only if the baseline exercised tile mode |
| `pipe.encoderSessions` | In-process NVENC sessions | Floor: if the baseline recorded ≥ 1, the run must still have ≥ 1 |
| `pipe.encodeSubmits` | Encode submits per frame | Floor: if the baseline recorded > 0, the run must still submit |
| `pipe.prefixHits` | B4 static-prefix reuse per frame | Info (1/frame in `static`/`filters`/`encode`; 0 in `light`/`heavy`/`4k`) |
| `pipe.vramMB` | The compositor's whole VRAM gauge: encoder slots + NVENC NV12 ring + spare pools + the canvas-shaped targets + the prefix/filter caches + the live source textures | **+10 % or +2 MB** per scene (see "The VRAM gate"); `n/a` against a baseline from an older gauge basis |
| `frameIntervalMs`, `laggedFrames`, `skippedFrames`, `layerDraws` | Pacing and context | Info |

`work mean` is deliberately the coarse signal. On a normal desktop the run-to-run spread is
easily 10–20 % (other processes, clocks, memory bandwidth), so the default is `-WorkTolerance 0.20`
rather than 10 %. The structural checks — passes, copies, readbacks and blits — are strict and are
the ones that enforce the GPU budget. Compose GPU time is also gated by `+0.5 ms`, but it is a
timing metric: both timing checks are skipped when the host is busy. On a quiet lab machine you
can tighten the work guard:

```powershell
pwsh -File tools/pipeline-budget.ps1 -WorkTolerance 0.10
```

### Tolerances and measurement controls

| Flag | Default | Meaning |
|---|---|---|
| `-WorkTolerance` | `0.20` | Relative increase allowed in `work mean` (0.10 = +10 %). |
| `-ComposeToleranceMs` | `0.5` | Absolute increase allowed in compose GPU mean. |
| `-CopyTolerance` | `0.0` | Extra copies/readbacks/blits per frame allowed; `0` means any increase fails. |
| `-PassTolerance` | `0.0` | Extra render passes per frame allowed; `0` means any new pass fails. |
| `-DamageTolerancePct` | `5.0` | Extra damaged-tile percentage points allowed. |
| `-VramTolerance` | `0.10` | Relative increase allowed in a scene's `pipe.vramMB`; an absolute `+2 MB` floor also applies (see "The VRAM gate"). |
| `-Runs` | `3` | Measurements per scene; the median work mean is kept. |
| `-PriorityClass` | `High` | Bench process priority. The baseline records it. |
| `-MaxCpuLoad` | `25` | Above this host CPU %, work/compose timing is `n/a`; counters still gate. |
| `-Retries` | `1` | Retry a crashed run once. Timeouts are not retried. |

The counters are printed by `render_bench` to two decimals. A single rare copy inside a long run
can therefore round to `0.00`; if you suspect one event, run longer (`-Seconds 30` or more) or
confirm it in PIX. The gate is a non-regression check, not a profiler.

The encoder floor checks exist because the `encode` scene deliberately falls back to the plain
static layout if `h264_nvenc` cannot start. Every `no increase` check would then pass with all
encoder work at zero. Once the baseline records a session (and submits), a later run that loses it
is reported as a regression. `slotCopies` is optional for compatibility with older baselines and
older prebuilt `render_bench` binaries: when the baseline has no `slotCopies` row the slot-copy
check is reported `n/a` rather than failing.

### The VRAM gate

`pipe.vramMB` is gated **per scene**, not as a total: the scenes differ by up to five times (`light`
16 MB, `heavy` 43 MB, `4k` 50 MB, `encode` 87 MB on this box, basis `sources`, re-baselined
2026-12-09), so a total would let one scene's growth hide another's.

The limit is `max(baseline x (1 + -VramTolerance), baseline + 2 MB)`:

- **+10 %** (`-VramTolerance 0.10`). The gauge is *arithmetic* over the allocations a frame makes -
  not a driver counter - so a same-build run on the same scenes is identical to the byte. The
  tolerance is therefore not for run-to-run noise (there is none) but for a legitimate rebalance
  (a spare-pool size change, one extra small target) while still failing for a real allocation:
  one 1080p canvas is 8.29 MB, which is +52 % on `light`, +19 % on `heavy` and +17 % on `4k`, i.e.
  caught on every scene. A 4K canvas (33.18 MB) or a 4K source is caught everywhere.
- **+2 MB absolute floor**, so a scene with a 0 baseline (`static`/`filters`, which report 0 while
  no canvas exists) does not fail on a few kilobytes of churn but does fail on a canvas.

A **decrease passes** (the gate is a ceiling) and the row prints
`note: VRAM is X MB below the baseline (Y MB): the gate is a ceiling, so a decrease passes;
re-baseline when convenient.` so a real saving is visible rather than silently carried.

**A baseline from an older gauge basis is reported `n/a`, not failed.** Each scene row carries
`vramBasis` (what `vram_estimate` counted when the row was measured); today that is `sources`. Before the
2026-12-09 re-baseline the committed rows said `pre-sources` - they were measured before AUDIT-VRAM 6.1
added the live source textures, which are up to 253 MB, so they were an **under-report**, and comparing
against them failed every scene. Such a row prints

```
  VRAM (MB)                    base       0.0  now      16.0  limit +10% (or +2.0 MB) n/a
  note: baseline VRAM was measured with an older gauge (basis 'pre-sources', now 'sources'): the
  VRAM check is n/a for this scene. Re-baseline with -Update on a release build (docs/PIPELINE-BUDGET.md).
```

`-Update` stamps the current basis on every row it writes. The committed baseline **was** re-baselined on
2026-12-09 (`7ba60cc`) on a release build, so every row now says `sources` and the VRAM gate checks for
real; the commit message recorded why the rows moved (the gauge learned to count the sources).

### Release-only baselines

Baselines are measured with a **release** build (`cargo run --release`, or `-Exe` pointing at a
`target\release\` binary). A debug `-Exe` prints

```
  note:     debug build (-Exe is not under a release directory): the VRAM row is arithmetic and
            comparable, the timing rows are not (see above), and -Update is refused.
```

and **`-Update` from a non-release binary is refused** (exit 1): a debug workout would be stamped
with debug timing, and the next release run would be compared against it. The VRAM row itself is
arithmetic and would agree in debug, which is why a debug run is still useful for a quick VRAM
check - it just cannot write a baseline.

---

## Updating the baseline

Only update the baseline when the measurement environment or the scene changes:

- a different GPU/adapter;
- a GPU driver update;
- an OS or power-profile change that changes clocks/behaviour;
- a change to the `render_bench` scene definitions, or to the chosen duration/scene list;
- **the VRAM gauge changes what it counts.** AUDIT-VRAM 6.1 added the live source textures (up to
  253 MB) to `vram_estimate`; rows committed before that were the *under-report*, not the truth. A
  re-baseline there is not "lowering the baseline to pass": the gate reports those rows `n/a` (basis
  `pre-sources`) until `-Update` stamps the current basis, and the commit message must say the gauge
  moved and why. That is exactly what the 2026-12-09 re-baseline (`7ba60cc`) did.

Do **not** update it because a code change failed the gate. If a change intentionally removes
work, show the before/after on the four GPU-budget states, update the baseline in the same change,
and explain why. If a change intentionally adds GPU work, it violates
[`GPU-BUDGET.md`](GPU-BUDGET.md) and needs a redesign, not a new baseline.

`-Update` rewrites the file with the scenes you pass; the default is all six. Do not run
`-Update -Scenes light` against the committed file unless you intentionally want a one-scene
baseline. Run `-Update` on a quiet host. If host CPU exceeds `-MaxCpuLoad`, the script still writes the
counters but prints a warning and stores the measured `hostCpuLoadPercent`; the work values in
that update are not a usable timing budget. The committed baseline was re-measured on a quiet release
build (2026-12-09), so its rows carry measured `hostCpuLoadPercent` values (7–17 %), not `null`.

`-Update` replaces the whole document, so re-measuring only some scenes means writing them to a
scratch `-BaselinePath` and merging the rows. That is how the three pending rows were recorded on
2026-12-04 without touching `light`/`heavy`/`4k`: `pwsh -Command` with `-Update -Scenes
static,filters,encode -BaselinePath <temp>\pb-pending.json -Exe
target\release\examples\render_bench.exe`, then the three rows were copied verbatim into the
committed file and the metadata (`capturedAt`, `note`, `bench.scenes`, `selection`) updated. (The whole
file was then re-baselined on 2026-12-09, so no row is byte-identical to the 2026-12-03/04 captures any
more.) Do not edit a row by hand; copy it from a logged `-Update` run.

### Pending scenes and the scene-list guard

The baseline supports a **pending marker**: a scene without a measured row can be present in
`scenes` as `{ "pending": true, "note": "..." }` and carries no numbers, so a placeholder can never
be mistaken for a budget. The gate refuses to compare any requested scene that is pending or absent.
The committed baseline used that policy until 2026-12-04, when `static`, `filters` and `encode` were
recorded on a quiet host and the markers were removed; all six scenes are now measured.

The guard still applies to any future placeholder or to a baseline file that covers only part of the
scene set. It prints the recorded scene list, the requested list, which scene(s) are missing, and the
exact `-Update` command. This is the message the committed baseline produced before the three rows
were recorded (kept as a description of the guard, not as current state):

```text
baseline was recorded with a different scene list: recorded [light, heavy, 4k], requested
[light, heavy, 4k, static, filters, encode]; no measured row for [static, filters, encode]
(marked pending: static, filters, encode).
  regenerate with: pwsh -NoProfile -File tools/pipeline-budget.ps1 -Update -Scenes light,heavy,4k,static,filters,encode
```

To record a pending scene, run `-Update` with a scene list that covers it. `-Update` replaces the
whole document, so pass every scene you want to keep:

```powershell
pwsh -NoProfile -File tools/pipeline-budget.ps1 -Update
```

Add `-Exe target\release\examples\render_bench.exe` if the workspace is mid-build, and keep any
non-default `-Seconds`, `-Runs` or `-PriorityClass` flags so the baseline matches the run you will
compare. The six-scene default rewrites all six rows; if you must record only some scenes without
re-measuring the others, write them to a scratch `-BaselinePath` and merge (see "Updating the
baseline"). One caveat for multi-scene lists: `pwsh -File` passes `light,heavy` as a single token,
which the `ValidateSet` rejects, so use `-Command` for those:

```powershell
pwsh -NoProfile -Command "& .\tools\pipeline-budget.ps1 -Update -Scenes static,filters,encode"
```

The baseline's `bench.scenes` is the list it actually measured. A requested scene outside that
list is refused with the same message. A deliberate subset of recorded scenes (`-Scenes light`) is
allowed; recorded scenes that you did not request are reported as a note, not an error.

The baseline is **machine-specific**. The committed file was captured on:

| Field | Value |
|---|---|
| Host | KELBOSGAMINGPC |
| CPU | AMD Ryzen 9 7950X3D |
| GPU | NVIDIA GeForce RTX 4070 Ti SUPER |
| Driver | 32.0.16.2101 |
| Backend | Dx12 |
| OS | Windows 11 Pro 10.0.26200 |
| Captured | 2026-12-09 (all six scenes, re-baselined; first measured 2026-12-03/04) |

On another machine, run `-Update -BaselinePath <local-file>` and keep that file local (or
regenerate it for that machine); do not overwrite the committed baseline with a different GPU.
`-SkipHardwareCheck` exists for a rough comparison, but a result across GPUs is not the gate.

### Baseline values (this machine)

| Scene | Work mean / p95 (ms) | Compose GPU (ms) | Passes / frame | Copies / frame | Readbacks / frame | Damage tiles | VRAM |
|---|---:|---:|---:|---:|---:|---:|---:|
| `light` | 1.13 / 1.28 | 0.02 | 1 | 0 | 1 | 0 % (0 tile frames) | 16 MB |
| `heavy` | 2.11 / 2.40 | 0.02 | 4 | 0 | 3 | 66.67 % (603 tile frames) | 43 MB |
| `4k` | 2.91 / 3.15 | 0.06 | 1 | 0 | 2 | 0 % (0 tile frames) | 50 MB |
| `static` | 1.09 / 1.25 | 0.00 | 1 | 0 | 1 | 3.91 % (604 tile frames) | 19 MB |
| `filters` | 1.19 / 1.31 | 0.01 | 2 | 0 | 1 | 0 % (0 tile frames) | 19 MB |
| `encode` | 1.12 / 1.30 | 0.01 | 1 | 2 | 1 | 3.62 % (606 tile frames) | 87 MB |

The baseline was re-measured on **2026-12-09** (`7ba60cc`) on a **release** build after the merge, so
every row carries the current `sources` VRAM basis and a measured `hostCpuLoadPercent` (7–17 % at
capture; all timing gates active). The first measurement was 2026-12-03/04; the 2026-12-09 re-baseline
exists because the VRAM gauge learned to count the live source textures (AUDIT-VRAM 6.1), which made the
old `pre-sources` rows an under-report the gate could not check (see "The VRAM gate" above). Hardware:
NVIDIA GeForce RTX 4070 Ti SUPER, driver 32.0.16.2101, Dx12; Windows 11 Pro 10.0.26200.

`filters` records `filterPasses: 1.00` because the three pointwise filters (colour correction,
chroma key, LUT) are fused into one pass by P1-3. This is the **first** recorded baseline for that
fused chain, so it is not a regression comparison against the old per-pass path (which reported
3 filter passes/frame); "Passes / frame" for `filters` is 2 (compose + the fused filter pass).

`prefixHits` is `1/frame` (3 layers) in `static`, `filters` and `encode`: their bottom layer is
still, so B4 static-prefix reuse is exercised there. It is `0` in `light`, `heavy` and `4k`, whose
full-screen test pattern moves every frame. `static` and `encode` also report B3 damage tiles
(3.91 % and 3.62 %), so partial damage is now covered on a quiet-machine baseline.

The JSON is the authoritative record; the table is a snapshot for readers.

### Schema

`tools/pipeline-budget-baseline.json` is versioned by `schema` and `schemaVersion`:

```json
{
  "schema": "ferrous.pipeline-budget",
  "schemaVersion": 1,
  "capturedAt": "2026-12-09T18:19:36Z",
  "machineSpecific": true,
  "host": { "machine": "...", "os": "...", "cpu": "...", "memoryGB": 31.7 },
  "gpu": { "name": "...", "driverVersion": "...", "driverDate": "...", "backend": "Dx12" },
  "bench": {
    "command": "...", "prebuilt": false, "durationSeconds": 10, "runs": 3,
    "selection": "median work mean",
    "priority": "High", "retries": 1,
    "maxCpuLoadPercent": 25,
    "scenes": ["light", "heavy", "4k", "static", "filters", "encode"]
  },
  "tolerances": { "workRelative": 0.2, "composeAbsoluteMs": 0.5, "copiesAbsolutePerFrame": 0, "passesAbsolutePerFrame": 0, "damageAbsolutePercent": 5, "vramRelative": 0.1, "vramFloorMB": 2 },
  "accepted": [
    {
      "scene": "heavy",
      "metric": "nv12PassesPerFrame",
      "max": 2,
      "reason": "L3: scaled JPEG Link is converted on the GPU instead of a BGRA read-back",
      "doc": "docs/GPU-BUDGET.md#2"
    }
  ],
  "scenes": {
    "light": {
      "durationSeconds": 10,
      "renderer": "NVIDIA GeForce RTX 4070 Ti SUPER (Dx12)",
      "vramBasis": "sources",
      "hostCpuLoadPercent": 11.0,
      "frameIntervalMs": 16.67,
      "laggedFrames": 0,
      "workMs": { "mean": 1.13, "p95": 1.28, "p99": 1.35, "max": 1.53 },
      "composeGpuMs": { "mean": 0.02, "p95": 0.02, "max": 0.02 },
      "pipe": {
        "composePasses": 1.0, "filterPasses": 0.0, "nv12Passes": 0.0,
        "canvasCopies": 0.0, "slotCopies": 0.0, "readbacks": 1.0,
        "encodeSubmits": 0.0, "encoderSessions": 0,
        "damageTilesPercent": 0.0, "vramMB": 16.0
      }
    },
    "static": {
      "durationSeconds": 10,
      "renderer": "NVIDIA GeForce RTX 4070 Ti SUPER (Dx12)",
      "vramBasis": "sources",
      "hostCpuLoadPercent": 15.0,
      "workMs": { "mean": 1.09, "p95": 1.25, "p99": 1.35, "max": 1.58 },
      "composeGpuMs": { "mean": 0.0, "p95": 0.01, "max": 0.01 },
      "pipe": {
        "composePasses": 1.0, "filterPasses": 0.0, "prefixHits": 1.0,
        "encoderSessions": 0, "damageTilesPercent": 3.91, "vramMB": 19.0
      }
    }
  }
}
```

A scene object with only `"pending": true` (and an explanatory `note`) is the placeholder a
partially measured baseline can carry. It contains no invented measurements; the gate exits 1 if
you request it. The committed baseline used one for `static`, `filters` and `encode` until they were
recorded on 2026-12-04; `bench.scenes` lists exactly the scenes with measured rows.

The `pipe` object carries every counter the bench prints, including the ones not gated
(`layerDraws`, `frameRepeats`, `idleHolds`, `skippedFrames`, `prefixMisses`, `prefixLayers`,
`damageCanvasTiles`, VRAM pools). `encodeSubmits` is floor-gated when it is non-zero, `slotCopies`
is gated as a copy counter when the baseline records it. Keeping the rest makes the baseline useful
when a later change needs a new check. `accepted` is optional and documented in "Accepted trades"
above; `-Update` preserves it.

---

## What the gate cannot catch

- **Busy-host timing.** When host CPU is above `-MaxCpuLoad`, the work and compose-ms checks are
  reported `n/a`; only the counters gate. That is deliberate (a competing build/game is not a
  code regression), but it means a timing regression can be missed on a busy machine. Use a quiet
  host for the timing budget; `hostCpuLoadPercent` in the baseline records an update's load.
- **Per-engine GPU utilisation.** `render_bench` reports compose-pass GPU time, not
  3D/Copy/VideoDecode/VideoEncode/VideoProcessing percentages, board power or process VRAM.
  Use [`tools/gpu-probe.ps1`](../tools/gpu-probe.ps1) with the four states in
  [`GPU-BUDGET.md`](GPU-BUDGET.md): idle/preview off, idle/preview on, typical active, encoding.
- **Blit cost and per-pass attribution.** `vpBlits` is a count. PIX (or GPUView) is needed for
  milliseconds, queue overlap and what a blit actually costs.
- **NV12 ingest.** No scene uses an NV12 source (`sourceNv12Passes 0`). A source-NV12 regression
  will not show up here; use the app, `FERROUS_PERF_LOG` `pipe/frame` lines and PIX for those.
- **The `encode` scene's fallback.** If `h264_nvenc` cannot start, `render_bench` prints a warning
  and keeps running the static layout with `sessions 0`. The session/submit floor catches that now
  that the baseline has a measured `encode` row (1 session, 1 submit/frame), on this machine/NVENC
  driver. A baseline without that row cannot catch it; record it on the machine that will gate.
- **Encoder internals.** Sessions, submits and slot copies are counts. They say nothing about
  bitrate, B-frames, encoder queue depth or per-frame encode milliseconds.
- **The app window, DWM, CEF/browser or OBS plugin.** Those have their own composition and GPU
  cost; the engine bench does not include them.
- **Latency and queues.** `render_bench` gives frame work and pacing, not p50/p95 engine latency,
  encoder queue depth or capture-to-display latency.
- **Thermals and power.** A hot or power-limited GPU can look like a regression. Run on a quiet
  machine and do not update the baseline under throttling.
- **A static-scene win, before the baseline is recorded.** `static` is the scene with a genuinely
  still full-canvas layer, strip and text, so it exercises B4 prefix hits and B3 partial damage. It
  is recorded now (`prefixHits` 1/frame over 3 layers, `damageTilesPercent` 3.91 %), so the B3
  percentage is gated and B4 reuse is visible, though `prefixHits` itself is info-only. `filters`
  deliberately full-composes each frame because a filtered dynamic layer is not damage-tile safe; it
  covers the filter passes, not the tile path.

## Scene coverage

| Scene | What it exercises | Blind spot |
|---|---|---|
| `light` | 1080p60 canvas, moving full-screen test pattern, scaled overlay, text, preview | Main canvas falls back to a full redraw: no B3 tile frames, no B4 prefix hits. No filters, NV12 or encoder. |
| `heavy` | `light` + 1080×1920 vertical canvas + Link JPEG output with a receiver attached | Vertical canvas produces damage-tile frames, but no static-prefix hits. Link receiver is not an encoder session. |
| `4k` | 3840×2160 canvas → 1920×1080 output (the P0-6 shape), plus a 1080p recording | Exercises compose/scaling and the recording's work; GPU counters still show no encoder session. No filters, B3 tile hits or B4 prefix hits. |
| `static` | Still full-canvas colour, still colour strip, still text overlay, one small moving 320×180 box. Designed to hit the B4 static prefix and damage only part of the canvas (~3 % of tiles per frame after warm-up). | No filters, NV12 or encoder. The box is the only animation. |
| `filters` | `static` layout with colour correction, chroma key and a real `.cube` LUT on the moving box. P1-3 fuses the three pointwise filters, so `filterPasses` is a steady 1/frame. | A filtered dynamic layer is not damage-tile safe, so it full-composes each frame; B3 tiles are not exercised here. No NV12 or encoder. |
| `encode` | `static` layout + in-process NVENC recording (`zero_copy_encoding`): one canvas → slot copy per frame, one `VideoProcessorBlt` per submitted picture, one session. | If NVENC cannot start the scene says so and runs the static layout; the encoder floor only gates once the baseline recorded the session. No NV12 ingest. |

All six rows are measured in the committed baseline. Together they guard compose passes, copies,
readbacks, work time, B4 prefix hits, B3 damage tiles, filter passes and encoder fabric. They are
still not a complete pipeline-coverage test: NV12 ingest, per-engine GPU utilisation, blit
milliseconds, encoder internals, the app window and latency remain outside the bench.
