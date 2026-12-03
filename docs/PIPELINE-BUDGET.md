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

It is a **local/manual** gate. Do not wire it into CI: it needs a real GPU, a quiet desktop and
several minutes of wall clock. No CI job should start GPU work.

---

## Run it

```powershell
# Compare the current build with the committed baseline (light, heavy, 4k; 10 s each).
pwsh -File tools/pipeline-budget.ps1

# A quieter, longer sample; useful when you suspect a small change.
pwsh -File tools/pipeline-budget.ps1 -Seconds 30

# Just one scene, and keep the parsed rows for a spreadsheet.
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
comparison.

Each scene is measured **three times** and the median work mean is kept. That is deliberate: a
single run on a shared desktop can be 50–100 % slower for a few seconds, and a median removes the
spike without making the baseline optimistic. A three-scene run is therefore roughly 2 m 20 s
(`-Seconds 10`, three runs per scene, ~15 s per run including warm-up). `-Runs 1` is about 45 s
but is only trustworthy on an otherwise idle machine. A cold `cargo` build is additional.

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
| `1` | Tool/configuration error: bench failed, baseline missing or invalid, wrong GPU/driver, timeout. |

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
| `pipe.repeatCopies` | NVENC repeat-frame `CopyResource`s per frame | No increase |
| `pipe.readbacks` | CPU picture readbacks per frame | No increase |
| `pipe.vpBlits` | `VideoProcessorBlt` calls per frame | No increase |
| `pipe.damageTilesPercent` | Damaged tiles redrawn as a share of canvas tiles | +5 percentage points, only if the baseline exercised tile mode |
| `pipe.prefixHits` | B4 static-prefix reuse per frame | Info (this bench has no static bottom layer) |
| `pipe.vramMB` | Encoder slots + NV12 pool + spare pools | Info (a gauge, not a work counter) |
| `frameIntervalMs`, `laggedFrames`, `skippedFrames`, `layerDraws`, `encodeSubmits` | Pacing and context | Info |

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

`-Update` rewrites the file with the scenes you pass; the default is all three. Do not run
`-Update -Scenes light` against the committed file unless you intentionally want a one-scene
baseline. Run `-Update` on a quiet host. If host CPU exceeds `-MaxCpuLoad`, the script still writes the
counters but prints a warning and stores the measured `hostCpuLoadPercent`; the work values in
that update are not a usable timing budget. The committed baseline's work rows are the quietest
observations from this shared box and therefore have `hostCpuLoadPercent: null`.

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

The work values are the quietest observations of the current build on this host. The machine is a
shared dev box and was busy during later median-of-3 captures, so `hostCpuLoadPercent` is `null`
for these rows and the JSON records `selection: "quietest observed work mean"`; the counters are
from the current `render_bench`, whose 4k scene now includes a 1080p recording. Regenerate on a
quiet host with `-Update` before treating the timing numbers as a strict budget. The structural
counters are already authoritative.

`prefixHits` is `0` in all three scenes: the bench's bottom layer (the full-screen test pattern)
moves every frame, so B4 static-prefix reuse is not exercised. See "What the gate cannot catch"
below.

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
    "maxCpuLoadPercent": 25, "scenes": ["light", "heavy", "4k"]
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
      "pipe": { "composePasses": 1.0, "canvasCopies": 0.0, "readbacks": 1.0, "damageTilesPercent": 0.0, "vramMB": 9.0 }
    }
  }
}
```

The `pipe` object carries every counter the bench prints, including the ones not gated
(`layerDraws`, `encodeSubmits`, `frameRepeats`, `idleHolds`, `skippedFrames`, `prefixMisses`,
`prefixLayers`, `damageCanvasTiles`, VRAM pools). Keeping them makes the baseline useful when a
later change needs a new check.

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
- **Paths the bench never enters.** No scene uses a filter (`filterPasses 0`) or an NV12 source
  (`sourceNv12Passes 0`). `4k` now starts a 1080p recording, but on this build it did not add a
  GPU encoder session (`encoderSessions 0`); the recording mainly changes compose/work time.
  A filter or NV12-ingest regression will not show up here; use the app,
  `FERROUS_PERF_LOG` `pipe/frame` lines and PIX for those.
- **The Qt shell, DWM, CEF/browser or OBS plugin.** Those have their own composition and GPU
  cost; the engine bench does not include them.
- **Latency and queues.** `render_bench` gives frame work and pacing, not p50/p95 engine latency,
  encoder queue depth or capture-to-display latency.
- **Thermals and power.** A hot or power-limited GPU can look like a regression. Run on a quiet
  machine and do not update the baseline under throttling.
- **A static-scene win.** B4/B3 hits are zero on the main canvas because the bench's bottom layer
  animates. `heavy`'s vertical canvas enters tile mode (`66.67 %`), but prefix hits stay `0`.
  A scene with a genuinely static lower layer is still needed to gate the common B4/B3 case.

## Scene coverage

| Scene | What it exercises | Blind spot |
|---|---|---|
| `light` | 1080p60 canvas, moving full-screen test pattern, scaled overlay, text, preview | Main canvas falls back to a full redraw: no B3 tile frames, no B4 prefix hits. No filters, NV12 or encoder. |
| `heavy` | `light` + 1080×1920 vertical canvas + Link JPEG output with a receiver attached | Vertical canvas produces damage-tile frames, but no static-prefix hits. Link receiver is not an encoder session. |
| `4k` | 3840×2160 canvas → 1920×1080 output (the P0-6 shape), plus a 1080p recording | Exercises compose/scaling and the recording's work; GPU counters still show no encoder session. No filters, B3 tile hits or B4 prefix hits. |

The `light` and `4k` rows are therefore a good guard for compose passes, copies, readbacks and
work time, not a complete pipeline-coverage test. Add a static-bottom-layer bench scene before
using this gate to protect B4 or B3 as a general rule.
