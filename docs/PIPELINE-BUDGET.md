# Pipeline budget: a repeatable render gate

**Status:** active gate for D8 / P2-4.
**Written:** 2026-12-03.
**Companion to:** [`PIPELINE-REBUILD-BRIEF.md`](PIPELINE-REBUILD-BRIEF.md) (P2-4) and
[`GPU-BUDGET.md`](GPU-BUDGET.md).

`tools/pipeline-budget.ps1` runs the existing `render_bench` on the GPU, parses the per-frame
work times and `PipelineCounters`, and compares them with a machine-specific baseline. It is the
repeatable version of the D8 measurement: a change that adds a pass, a copy or a readback fails
with exit code 2; a work-time or compose-ms regression fails on a quiet host instead of being
argued about in review.

The gate covers all six `render_bench` scenes: `light`, `heavy`, `4k`, `static`, `filters` and
`encode`. The last three close the coverage gaps that the original three left open (B4 static
prefix, B3 damage tiles, GPU filters and a real in-process NVENC session). The committed baseline
has measured rows for the first three; the other three are marked **pending** and the gate refuses
to compare them until a quiet-machine `-Update` records them (see "Pending scenes and the scene-list
guard").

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
```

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
| `0` | Clean, or the baseline was updated successfully. |
| `2` | A regression against the baseline. |
| `1` | Tool/configuration error: bench failed, baseline missing/invalid, a pending or unrecorded scene, wrong GPU/driver, timeout. |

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
| `pipe.prefixHits` | B4 static-prefix reuse per frame | Info (the `static`/`filters`/`encode` scenes exercise it; the recorded scenes do not) |
| `pipe.vramMB` | Encoder slots + NV12 pool + spare pools | Info (a gauge, not a work counter) |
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

---

## Updating the baseline

Only update the baseline when the measurement environment or the scene changes:

- a different GPU/adapter;
- a GPU driver update;
- an OS or power-profile change that changes clocks/behaviour;
- a change to the `render_bench` scene definitions, or to the chosen duration/scene list.

Do **not** update it because a code change failed the gate. If a change intentionally removes
work, show the before/after on the four GPU-budget states, update the baseline in the same change,
and explain why. If a change intentionally adds GPU work, it violates
[`GPU-BUDGET.md`](GPU-BUDGET.md) and needs a redesign, not a new baseline.

`-Update` rewrites the file with the scenes you pass; the default is all six. Do not run
`-Update -Scenes light` against the committed file unless you intentionally want a one-scene
baseline. Run `-Update` on a quiet host. If host CPU exceeds `-MaxCpuLoad`, the script still writes the
counters but prints a warning and stores the measured `hostCpuLoadPercent`; the work values in
that update are not a usable timing budget. The committed baseline's work rows are the quietest
observations from this shared box and therefore have `hostCpuLoadPercent: null`.

### Pending scenes and the scene-list guard

The committed baseline uses the **pending marker** policy: a scene without a measured row is
present in `scenes` as `{ "pending": true, "note": "..." }` and carries no numbers. `light`,
`heavy` and `4k` are measured; `static`, `filters` and `encode` are pending. `-Update` replaces the
whole document, so a full update records real rows and removes the pending markers.

The gate refuses to compare any requested scene that is pending or absent. It prints the recorded
scene list, the requested list, which scene(s) are missing, and the exact `-Update` command:

```text
baseline was recorded with a different scene list: recorded [light, heavy, 4k], requested
[light, heavy, 4k, static, filters, encode]; no measured row for [static, filters, encode]
(marked pending: static, filters, encode).
  regenerate with: pwsh -NoProfile -File tools/pipeline-budget.ps1 -Update -Scenes light,heavy,4k,static,filters,encode
```

This is why the default six-scene command currently exits **1** instead of running: the committed
baseline has no measured encoder/filter/static rows, and comparing against invented or borrowed
numbers would be worse than refusing. Record them once on a quiet machine with:

```powershell
pwsh -NoProfile -File tools/pipeline-budget.ps1 -Update
```

The six-scene default is used, so that single command replaces the three pending markers with
measured rows. Add `-Exe target\release\examples\render_bench.exe` if the workspace is mid-build,
and keep any non-default `-Seconds`, `-Runs` or `-PriorityClass` flags so the baseline matches the
run you will compare. The guard's suggested command preserves the rows a baseline already has and
adds the missing ones; that matters if someone kept a local one-scene or three-scene baseline.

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

On another machine, run `-Update -BaselinePath <local-file>` and keep that file local (or
regenerate it for that machine); do not overwrite the committed baseline with a different GPU.
`-SkipHardwareCheck` exists for a rough comparison, but a result across GPUs is not the gate.

### Baseline values (this machine)

| Scene | Work mean / p95 (ms) | Compose GPU (ms) | Passes / frame | Copies / frame | Readbacks / frame | Damage tiles | VRAM |
|---|---:|---:|---:|---:|---:|---:|---:|
| `light` | 2.49 / 3.30 | 0.02 | 1 | 0 | 1 | 0 % (0 tile frames) | 9 MB |
| `heavy` | 5.51 / 7.80 | 0.02 | 2 | 0 | 3 | 66.67 % (564 tile frames) | 18 MB |
| `4k` | 7.53 / 8.74 | 0.09 | 1 | 0 | 2 | 0 % (0 tile frames) | 33 MB |
| `static` | pending | pending | pending | pending | pending | pending | pending |
| `filters` | pending | pending | pending | pending | pending | pending | pending |
| `encode` | pending | pending | pending | pending | pending | pending | pending |

The work values are the quietest observations of the current build on this host. The machine is a
shared dev box and was busy during later median-of-3 captures, so `hostCpuLoadPercent` is `null`
for these rows and the JSON records `selection: "quietest observed work mean"`; the counters are
from the current `render_bench`, whose 4k scene now includes a 1080p recording. Regenerate on a
quiet host with `-Update` before treating the timing numbers as a strict budget. The structural
counters are already authoritative.

`prefixHits` is `0` in the three measured scenes: their bottom layer (the full-screen test pattern)
moves every frame, so B4 static-prefix reuse is not exercised. The pending `static`, `filters` and
`encode` scenes exist to cover that path. See "What the gate cannot catch" below.

The JSON is the authoritative record; the table is a snapshot for readers.

### Schema

`tools/pipeline-budget-baseline.json` is versioned by `schema` and `schemaVersion`:

```json
{
  "schema": "ferrous.pipeline-budget",
  "schemaVersion": 1,
  "capturedAt": "2026-12-03T19:39:29Z",
  "machineSpecific": true,
  "host": { "machine": "...", "os": "...", "cpu": "...", "memoryGB": 31.7 },
  "gpu": { "name": "...", "driverVersion": "...", "driverDate": "...", "backend": "Dx12" },
  "bench": {
    "command": "...", "prebuilt": true, "durationSeconds": 10, "runs": 3,
    "selection": "quietest observed work mean", "priority": "High", "retries": 1,
    "maxCpuLoadPercent": 25,
    "scenes": ["light", "heavy", "4k", "static", "filters", "encode"]
  },
  "tolerances": { "workRelative": 0.2, "composeAbsoluteMs": 0.5, "copiesAbsolutePerFrame": 0, "passesAbsolutePerFrame": 0, "damageAbsolutePercent": 5 },
  "scenes": {
    "light": {
      "durationSeconds": 10,
      "renderer": "NVIDIA GeForce RTX 4070 Ti SUPER (Dx12)",
      "hostCpuLoadPercent": null,
      "frameIntervalMs": 16.67,
      "laggedFrames": 0,
      "workMs": { "mean": 2.49, "p95": 3.30, "p99": 3.64, "max": 4.56 },
      "composeGpuMs": { "mean": 0.02, "p95": 0.02, "max": 0.02 },
      "pipe": {
        "composePasses": 1.0, "filterPasses": 0.0, "nv12Passes": 0.0,
        "canvasCopies": 0.0, "slotCopies": 0.0, "readbacks": 1.0,
        "encodeSubmits": 0.0, "encoderSessions": 0,
        "damageTilesPercent": 0.0, "vramMB": 9.0
      }
    },
    "static": { "pending": true, "note": "No measured row yet; -Update fills it." }
  }
}
```

A scene object with only `"pending": true` (and an explanatory `note`) is the placeholder used by
the committed baseline. It contains no invented measurements; the gate exits 1 if you request it.
`-Update` rewrites the document from real runs, so pending markers disappear once the six scenes
have been recorded. `bench.scenes` lists only scenes with measured rows until then.

The `pipe` object carries every counter the bench prints, including the ones not gated
(`layerDraws`, `frameRepeats`, `idleHolds`, `skippedFrames`, `prefixMisses`, `prefixLayers`,
`damageCanvasTiles`, VRAM pools). `encodeSubmits` is floor-gated when it is non-zero, `slotCopies`
is gated as a copy counter when the baseline records it. Keeping the rest makes the baseline useful
when a later change needs a new check.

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
  and keeps running the static layout with `sessions 0`. The session/submit floor catches that only
  once the baseline has a measured `encode` row; a pending `encode` baseline cannot. Record the
  baseline on the machine/NVENC driver that will gate.
- **Encoder internals.** Sessions, submits and slot copies are counts. They say nothing about
  bitrate, B-frames, encoder queue depth or per-frame encode milliseconds.
- **The Qt shell, DWM, CEF/browser or OBS plugin.** Those have their own composition and GPU
  cost; the engine bench does not include them.
- **Latency and queues.** `render_bench` gives frame work and pacing, not p50/p95 engine latency,
  encoder queue depth or capture-to-display latency.
- **Thermals and power.** A hot or power-limited GPU can look like a regression. Run on a quiet
  machine and do not update the baseline under throttling.
- **A static-scene win, before the baseline is recorded.** `static` is the scene with a genuinely
  still full-canvas layer, strip and text, so it exercises B4 prefix hits and B3 partial damage.
  Its baseline is pending, so B4/B3 are not gated yet. `filters` deliberately full-composes each
  frame because a filtered dynamic layer is not damage-tile safe; it covers the filter passes, not
  the tile path.

## Scene coverage

| Scene | What it exercises | Blind spot |
|---|---|---|
| `light` | 1080p60 canvas, moving full-screen test pattern, scaled overlay, text, preview | Main canvas falls back to a full redraw: no B3 tile frames, no B4 prefix hits. No filters, NV12 or encoder. |
| `heavy` | `light` + 1080×1920 vertical canvas + Link JPEG output with a receiver attached | Vertical canvas produces damage-tile frames, but no static-prefix hits. Link receiver is not an encoder session. |
| `4k` | 3840×2160 canvas → 1920×1080 output (the P0-6 shape), plus a 1080p recording | Exercises compose/scaling and the recording's work; GPU counters still show no encoder session. No filters, B3 tile hits or B4 prefix hits. |
| `static` | Still full-canvas colour, still colour strip, still text overlay, one small moving 320×180 box. Designed to hit the B4 static prefix and damage only part of the canvas (~3 % of tiles per frame after warm-up). | No filters, NV12 or encoder. The box is the only animation. |
| `filters` | `static` layout with colour correction, chroma key and a real `.cube` LUT on the moving box, so `filterPasses` is a steady 3/frame. | A filtered dynamic layer is not damage-tile safe, so it full-composes each frame; B3 tiles are not exercised here. No NV12 or encoder. |
| `encode` | `static` layout + in-process NVENC recording (`zero_copy_encoding`): one canvas → slot copy per frame, one `VideoProcessorBlt` per submitted picture, one session. | If NVENC cannot start the scene says so and runs the static layout; the encoder floor only gates once the baseline recorded the session. No NV12 ingest. |

The first three rows are measured in the committed baseline; the last three are pending until
`-Update` records them. Together they guard compose passes, copies, readbacks, work time, B4 prefix
hits, B3 damage tiles, filter passes and encoder fabric. They are still not a complete
pipeline-coverage test: NV12 ingest, per-engine GPU utilisation, blit milliseconds, encoder
internals, the Qt shell and latency remain outside the bench.
