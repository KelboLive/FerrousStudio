# Benchmark automation: one command, one result, one gate

`tools/bench-all.ps1` runs the measurable suite in a fixed order, serializes every phase (only
one Ferrous process at a time), reads each tool's schema-versioned JSON result, and writes:

- `<OutDir>\run-<utcstamp>-<gitsha>.json` — every measured metric, the raw log and result-document
  paths, the machine key, PASS/FAIL/INVALID/PENDING per phase, and `pending[]`;
- `<OutDir>\run-<utcstamp>-<gitsha>.md` — the same as a Markdown report, with deltas against the
  baseline (and a prominent PENDING note when `-Pending` was used);
- `<OutDir>\logs\<utcstamp>\` — the raw stdout/stderr of every launched process, plus each tool's
  JSON result (`render-<scene>-<run>.json`, `vertical-cost\vertical-cost.json`,
  `encode-budget\gpu-encode-budget.json`); the Link soak keeps `report.txt`/`report.json` under
  `<OutDir>\link\<stamp>\`;
- `<OutDir>\baseline.json` (unless `-Baseline` points elsewhere).

It is a gate, not a benchmark browser: it exits `0` only when every executed phase passes. A phase
explicitly pended with `-Pending` is reported PENDING and never fails the run — see
[Pending phases](#pending-phases); a release run must not use it.

It does not re-implement the existing gates. `tools/pipeline-budget.ps1` is called and its exit
code/summary is the verdict; `vertical-cost`, `gpu-encode-budget` and `soak-link` are called with
their `-Json` (`--json` for `render_bench`) outputs and read as result documents, not prose;
`soak-av` is called and its `report.txt` is parsed (it has no JSON result yet). Only
`render_bench` and the Qt shell's `--bench` mode are driven directly (nothing else runs those
rows).

Every phase leaves its tool's own result document in the run folder, and every number in the run
JSON comes from such a document. The human text (render_bench's console lines, each tool's table,
`report.txt`) is kept under `logs\<stamp>\` for people; the harness no longer re-parses it.

---

## Usage

```powershell
pwsh -File tools/bench-all.ps1                        # Quick: matrix + budget + preview
pwsh -File tools/bench-all.ps1 -Mode Full             # + vertical-cost, encode rows, 2 min Link
pwsh -File tools/bench-all.ps1 -Mode Soak             # Full + the 30 min A/V recording
pwsh -File tools/bench-all.ps1 -Runs 1 -MeasureSec 5  # cheap smoke of the harness itself
pwsh -File tools/bench-all.ps1 -DryRun                # print the plan; execute nothing
pwsh -File tools/bench-all.ps1 -UpdateBaseline        # record this machine's baseline
pwsh -File tools/bench-all.ps1 -AllowMachineChange    # compare across a GPU/driver change
pwsh -File tools/bench-all.ps1 -Pending preview       # preview's threshold is reported PENDING
```

| Parameter | Default | Meaning |
|---|---|---|
| `-Mode` | `Quick` | `Quick`, `Full` or `Soak` (see the phase table). |
| `-Runs` | `3` | Runs per `render_bench` scene and per preview bench; the median row is kept. `1..5`, matching `pipeline-budget`'s range. |
| `-WarmupSec` | `3` | Passed to `render_bench` as `--warmup` (its pre-counter sleep) and dropped from the preview window's samples. |
| `-MeasureSec` | `10` | Measured seconds per `render_bench` scene (and `pipeline-budget -Seconds`). The encode rows keep their documented 40 s sampling window. |
| `-OutDir` | `ui-qt\build\bench` | Results, logs, temp profile stores, and the default baseline. |
| `-Baseline` | `<OutDir>\baseline.json` | Baseline document to compare against. |
| `-UpdateBaseline` | off | Re-record the baseline. Prints a warning: a baseline change is a product decision. |
| `-DryRun` | off | Print every command, the result documents it reads and the baseline path; execute nothing. |
| `-NoRebuild` | off | Do not build; every required binary must already exist. |
| `-AllowRunning` | off | Proceed with another `ferrous_qt.exe` running (single-instance lock + global hotkey). |
| `-AllowMachineChange` | off | Compare against a baseline recorded on different hardware. |
| `-Pending` | (none) | Comma list of phases (`render_bench`, `pipeline_budget`, `preview`, `vertical_cost`, `encode_budget`, `link_soak`, `soak_av`). Each still runs and keeps its numbers, but its threshold outcome is reported **PENDING** instead of PASS/FAIL and never fails the run. An unknown name is a preflight error (exit 2). Never for a release run — see [Pending phases](#pending-phases). |
| `-KeepTemp` | off | Keep the per-run profile/config directories. |
| `-LinkMinutes` | `2` | Link soak length for `Full`/`Soak`. |
| `-AvMinutes` | `30` | A/V soak length for `Soak`. |
| `-HidePanel` | (none) | Forwarded to `soak-av` in `Soak` mode (`-HidePanel <name>`, e.g. `preview`): close that Qt panel once the startup layout applies. |
| `-WindowSize` | `1440x725` | Qt client size for every launch (`--window-size`, the documented parity size). |
| `-Theme` | `graphite` | `graphite`, `glass` or `broadcast`. |
| `-QtBinDir` | `D:\Qt\6.8.3\msvc2022_64\bin` | Prepended to `PATH` for the Qt shell. |

Exit codes:

| Code | Meaning |
|---|---|
| `0` | PASS — every executed phase passed (or `-DryRun` printed the plan). A PENDING phase never changes this. |
| `1` | FAIL — a phase hit a gate threshold. |
| `2` | Error — missing binary, build failed, another `ferrous_qt` is running, bad config (including an unknown `-Pending` phase name). |
| `3` | INVALID — the host was busy, or a phase could not produce a valid measurement (e.g. `vertical-cost` never showed the engine ring, `soak-av` RESULT: INVALID). |

A child tool's exit code is mapped to the phase, not passed through: `vertical-cost` `2` is
INVALID (it means "not measured"), `gpu-encode-budget` `1` is INVALID rows and `2` is a setup
error (failed phase, with `encodeBudget.verdict = ERROR` in the run JSON). The suite's own exit
`2` stays for its preflight/launch/build errors, so a child's setup error fails the gate with the
tool's error text rather than pretending a measurement ran.

The last line is always one line:

```text
[bench] result=PASS phases=render_bench=PASS,pipeline_budget=PASS,preview=PASS out=D:\...\run-20261207-143000Z-abc123def456.json pending=none
```

`pending=` is `none` on a clean run, or the applied pended phases:

```text
[bench] result=PASS phases=render_bench=PASS,pipeline_budget=PASS,preview=PENDING out=D:\...\run-20261207-143000Z-abc123def456.json pending=preview
```

---

## Phases

Everything is serial: `render_bench` → `pipeline-budget` → preview → (Full) `vertical-cost` →
`gpu-encode-budget` → Link soak → (Soak) A/V soak.

| Mode | Phase | Tool / command | What it measures |
|---|---|---|---|
| Quick | `render_bench` | `target\release\examples\render_bench.exe <MeasureSec> gpu <scene> --warmup <WarmupSec> --json <OutDir>\logs\<stamp>\render-<scene>-<run>.json` for `light`, `static`, `filters`, `heavy`, `4k`, `encode`, `studio`, × `-Runs` | Work mean/p95/p99/max, compose GPU time, `pipe/frame` counters (passes, copies, read-backs, sessions, VRAM) — from `ferrous.render-bench v1`. |
| Quick | `pipeline_budget` | `tools\pipeline-budget.ps1 -Seconds <MeasureSec> -Runs <Runs> -Exe <prebuilt render_bench>` | The six-scene non-regression gate, against `tools/pipeline-budget-baseline.json`. |
| Quick | `preview` | `ferrous_qt.exe --bench --show-panel preview --verify-dir <temp> --theme graphite --window-size 1440x725` × `-Runs`, `FERROUS_PERF_LOG=1` | Compositor presents/s vs the engine ring's publication rate, and whether the ring's frame counter advances. |
| Full | `vertical_cost` | `tools\vertical-cost.ps1 -Scene animated -Seconds 20 -OutDir <OutDir>\logs\<stamp>\vertical-cost -Json <...>\vertical-cost.json` | 3D usage (and the engine's vertical-compose ms) for V visible / V closed / both closed — from `ferrous.vertical-cost v1`. Exit 2 (not measured) is INVALID, not FAIL. |
| Full | `encode_budget` | `tools\gpu-encode-budget.ps1 -Rows nvenc,x264 -Seconds 40 -OutDir <...>\logs\<stamp>\encode-budget -WorkDir <...>\temp\<stamp>\encode-budget -Json <...>\gpu-encode-budget.json` | App-pid 3D/VideoEncode during a 1080p60 record, one row per encoder — from `ferrous.gpu-encode-budget v1`. Exit 1 = INVALID rows (gate), exit 2 = setup error. |
| Full | `link_soak` | `tools\soak-link.ps1 -Minutes 2 -Codec jpeg85 -Keep -Output <OutDir>\link\<stamp> -Json <...>\report.json` | Hand-off p50/p95/max, send-queue depth, audio ratio/denominator, encode rates, memory slope, verdict — from `ferrous.soak-link v1`. The document is first validated against the run (`run.minutes`/`run.seconds` and the audio denominator's own wall span); one re-read after 1.5 s, then the phase fails if it still describes another run. |
| Soak | `soak_av` | `tools\soak-av.ps1 -Shell qt -Exe ui-qt\build\ferrous_qt.exe -Minutes 30 [-HidePanel <name>] -Output <OutDir>\soak\<stamp>.mkv` | Duration, frames vs expected, PTS gaps, A/V delta, host-quiet, `RESULT:`. |

`gpu-probe.ps1` is deliberately **not** automated. It is an interactive, key-marked probe (press
`I`/`H`/`D`/`C`/`O`/`M`/`Q` in its console while you reproduce the interaction); automating it
would only sample the idle desktop and attribute nothing. Run it by hand when you need per-phase
GPU attribution.

Quick therefore runs `render_bench` twice for the six shared scenes: once for the matrix (which also
covers `studio` and stores the baseline deltas) and once inside `pipeline-budget` (the authoritative
six-scene gate against its own baseline). That duplication is deliberate — the suite never
re-implements `pipeline-budget`'s comparison rules — and is the main cost of a Quick run.

---

## What is read (and from which result document)

Every phase reads a schema-versioned result document written by the tool. A required document or
field that is missing **fails the phase** with the path (schema drift is never a silent 0); a
*present* `null` stays `null` in the run JSON (an unmeasured number is never coerced to 0).
`pipeline-budget`, the Qt `--bench` preview log and `soak-av`'s `report.txt` are the exceptions
(no JSON yet) and are read from their text, as noted below.

### `ferrous.render-bench` v1 (`render_bench --json <path>`)

One document per scene × run, `logs\<stamp>\render-<scene>-<run>.json`; the console lines stay in
`render-<scene>-<run>.log` for people. The run JSON collects them under
`renderBench.<scene>.json` (median run) and `.jsonFiles` (every run).

| Schema field | Run-JSON field | Unit |
|---|---|---|
| `frame.workMs.mean/p95/p99/max` | `workMeanMs/workP95Ms/workP99Ms/workMaxMs` | ms |
| `frame.intervalMs.mean` | `frameIntervalMs` | ms |
| `frame.lagged` | `laggedFrames` | frames |
| `composeGpuMs.meanMs/p95Ms/maxMs` | `composeGpuMeanMs/P95Ms/MaxMs` | ms |
| `pipe.passesPerFrame.compose/filter/nv12/sourceNv12/total` | `composePasses/filterPasses/nv12Passes/sourceNv12Passes/totalPasses` | per frame |
| `pipe.layerDrawsPerFrame` | (row `LayerDrawsPerFrame`, not stored) | per frame |
| `pipe.copiesPerFrame.canvas/slot/repeat` | `canvasCopies/encoderSlotCopies/repeatCopies` | per frame |
| `pipe.readbacksPerFrame.total/bgra` | `readbacks` (`BgraReadbacksPerFrame` not stored) | per frame |
| `pipe.vpBlitsPerFrame` | `vpBlits` | per frame |
| `pipe.encodeSubmitsPerFrame` | `encodeSubmits` | per frame |
| `pipe.sessions` | `encoderSessions` | count |
| `pipe.vramMB.total` | `vramMB` | MB |
| `studio.held/previewGpuMs` | `studioHeld/previewGpuMs` (studio scene only) | bool / ms |
| `pipe.available` | (must be `true`; `false` fails the scene) | bool |

A missing document (a pre-`--json` binary, a crash, or a timeout) is a failed scene. The row's
older property names are kept because they are the `ferrous.bench-all.baseline` v1 keys, so an
existing baseline still compares. The `studio` and `projector*` rows are in the per-run document;
only the studio `held`/`previewGpuMs` pair is copied into the run JSON (the projector rows are
informational and are not gated).

### `ferrous.vertical-cost` v1 (`vertical-cost.ps1 -Json <path>`)

Written on measured **and** invalid runs. The run JSON stores `states`, plus `verdict`, `invalid[]`
and the document path.

| Schema field | Run-JSON field | Unit |
|---|---|---|
| `states.{vVisible,vClosed,vFloor}.d3dAvgPct` | `vertical.<slot>.d3dAvg` | % |
| `states.<slot>.d3dMaxPct` | `vertical.<slot>.d3dMax` | % |
| `states.<slot>.samples` | `vertical.<slot>.samples` | count |
| `states.<slot>.hLive` | `vertical.<slot>.hLive` | bool |
| `states.<slot>.vFrames` | `vertical.<slot>.vFrames` | bool / null |
| `states.<slot>.canvasMs` | `vertical.<slot>.canvasMs` | ms |
| `verdict` | `vertical.verdict` | PASS / INVALID |

Exit 2 is the tool's "not measured": the phase is **INVALID**, never FAIL, and its `invalid[]`
lines carry the reason (H off the engine ring, no vertical frame, no 3D samples). Exit 0 with a
verdict other than `PASS`, or a missing state, is also INVALID. The human table
(`V visible (H visible)  3D …`, `H live:`, `V frames:`, `engine: vertical canvas …`) is in the log.

### `ferrous.gpu-encode-budget` v1 (`gpu-encode-budget.ps1 -Json <path>`)

| Schema field | Run-JSON field | Unit |
|---|---|---|
| `rows[].row` | `encode[].row` | name |
| `rows[].valid` | `encode[].valid` | bool |
| `rows[].d3dAvgPct` / `d3dMaxPct` | `encode[].d3dAvg` / `d3dMax` | % |
| `rows[].videoEncodePct` | `encode[].vencAvg` | % |
| `rows[].engineSessions` | `encode[].engineSessions` | count |
| `rows[].soakResult` | `encode[].soakResult` | PASS / FAIL / INVALID / null |
| `rows[].note`, `soakLog`, `engineLog` | `encode[].note/soakLog/engineLog` | text / path |
| `verdict`, `exitCode`, `error`, `workDir` | `encodeBudget.*` | — |

Exit 1 means the tool marked at least one row INVALID (the gate, as before); exit 2 is a setup
error (missing exe, unknown row) and is reported as a setup error with the tool's `error` text. A
row whose soak reported `RESULT=INVALID` (busy host) makes the phase INVALID; a soak `FAIL` fails
it. The human row table is in the log.

### `ferrous.soak-link` v1 (`report.json` beside `report.txt`)

`checks[]` carries the status of every check by name; `numbers` carries the values. Status names
are looked up by check name, so a renamed number can never borrow another check's status.

| Schema field | Run-JSON field | Unit |
|---|---|---|
| `checks[].name/status/detail` | `link.checks[]` (and `link.<area>Status`) | — |
| `run.minutes` / `run.seconds` | `link.runMinutes` / `link.runSeconds` | min / s |
| `numbers.handoff.p50Ms/p95Ms/maxMs/samples` | `link.handoffP50/P95/Max/Samples` | ms / count |
| `numbers.queue.p95KB/maxClientKB/limitKB/cuts` | `link.queueP95KB/queueMaxClientKB/queueLimitKB/queueCuts` | KB / count |
| `numbers.queue.clients/videoMaxFrames/videoLimitFrames/budgetKB` | `link.queueClients/queueVideoMaxFrames/queueVideoLimitFrames/queueBudgetKB` | count / KB |
| `numbers.audio.ratio/connectedSec/downSec/wallSec/sessions/requiredRatio` | `link.audioRatio/audioConnectedSec/audioDownSec/audioWallSec/audioSessions/audioRequired` | × / s / count |
| `numbers.staticRate.meanPerSec`, `animatedRate.meanPerSec` | `link.staticRate`, `link.animatedRate` | /s |
| `numbers.memory.startMB/endMB/maxMB/slopeMBPerMin/limitMBPerMin` | `link.memoryStartMB/EndMB/MaxMB/memorySlope/memoryLimitMBPerMin` | MB / MB/min |
| `numbers.unexpectedDisconnects.unexpected/lastError` | `link.unexpectedDisconnects/unexpectedLastError` | count / text |
| `verdict`, `exitCode` | `link.result`, `link.exitCode` | PASS / FAIL, 0–7 |
| (harness check, not a tool field) | `link.matchesRun`, `link.runMismatch[]` | bool / text |

The audio denominator is the receiver's summed *connected* span (the tool's C1 correction), so the
forced-kill/reconnect gap does not count against it. `report.txt` stays as the human report.

#### The document must describe the run

A Full run printed `audio 3 x nominal over 1 s connected ... need >= 3` from a document whose saved
copy said `0.9994 x over 117.6 s`. Two separate defects produced that, and both are fixed:

1. **The console numbers were a format string.** `Format-Num $value 1` (and `3`) passed an integer
   where the helper's second parameter is a .NET *custom format string*, and `"1"`/`"3"` are literal
   text in one — so those fields printed the digit instead of a value. Every such call site (preview
   ratio, vertical and encode percentages, canvas ms, the Link audio line, the soak durations and
   shortfall) now passes `'0.0'` / `'0.000'`. A number printed as `1` or `3` was never a measurement.
2. **Nothing tied the parsed document to the run.** Before any number from it is gated, the harness
   now validates `report.json` against the phase:

   - `run.minutes` must equal `-LinkMinutes` (and `run.seconds` the same length in seconds); a document
     with neither field cannot be tied to a run and fails;
   - `numbers.audio.wallSec` (the audio denominator's own wall span, when the tool measured audio)
     must be at least `run length − max(15 s, 10 %)` and at most `2 × run length + 120 s`. The good
     document above passes at 117.6 s of a 120 s run; a 1 s span does not.

   A document that fails either check is re-read **once** after 1.5 s (the read can race the tool's
   result write). If it still does not describe the run, the phase **fails** with the path, the
   requested length and what the document says, and **none of its numbers are gated or printed as
   this run's**: `link.matchesRun = false`, `link.runMismatch[]` carries the reasons, and the Markdown
   report names the mismatch instead of the numbers. The null-stays-null rule is unchanged — a
   missing number is still `null`, never `0`, and the thresholds (`p95 250 / max 500 ms`, the tool's
   own `verdict`) are unchanged.

### `pipeline-budget.ps1` (text; the tool has no JSON)

The gate is the tool's own exit code (`2` regression, `1` config/error). For the report:

| Field | Regex |
|---|---|
| pass summary | `^PASS: no regressions in (\d+) scene` |
| regression count | `^REGRESSIONS \((\d+)\):` |
| tool error | `^pipeline-budget: error: (.+)$` |

### `ferrous_qt --bench` (stderr, `QT_ASSUME_STDERR_HAS_CONSOLE=1`)

```text
[qml] compositor fps 63
[shared-preview-stats] path=engine shared texture fps=59.98 frames=492 size=1920x1080 format=BGRA8 gen=1 active=1
```

| Field | Regex |
|---|---|
| compositor presents/s (1 Hz) | `\[qml\] compositor fps\s+(\d+)` |
| ring stats (4 Hz) | `\[shared-preview-stats\] path=(?<path>.+?) fps=(?<fps>[0-9.]+) frames=(?<frames>\d+) size=(?<size>\d+x\d+) format=(?<format>\S+) gen=(?<gen>\d+) active=(?<active>\d+)` |

Measured window: the first `-WarmupSec` compositor samples and `WarmupSec × 4` stats samples are
dropped. The composite ratio is `mean(compositor fps) / mean(ring fps)`.

### `soak-av.ps1` (`<Output>.report.txt`, text; no JSON result yet)

| Field | Regex |
|---|---|
| verdict | `^RESULT:\s*(PASS|FAIL|INVALID)$` (multiline) |
| container duration | `^container duration:\s+([0-9.]+) s` |
| measured wall clock | `^measured wall clock:\s+([0-9.]+) s` |
| video / expected frames | `^video frames:\s+(\d+)`, `^expected frames:\s+(\d+)` |
| shortfall | `^frame-count shortfall:\s+(\d+|n/a) \(([0-9.]+)% of expected` |
| PTS gaps | `^PTS gaps > 1\.5 frame:\s+(\d+|n/a) \(largest ([0-9.]+ s|none|n/a); the gaps represent (\d+|n/a) frame slots\)` |
| A/V delta | `^A/V duration delta:\s+([0-9.]+ s) \(video ([0-9.]+ s) - audio ([0-9.]+ s)\)` |
| host quiet | `^host quiet:\s+(yes|NO|unavailable)` |

### JSON write timing (two caveats)

1. **`render_bench` writes its JSON once, after the measured window.** A crash, a watchdog kill or
   a timeout leaves no document, so the harness treats that scene as failed — there is no partial
   result to salvage. A successful exit with no JSON means an old binary without `--json`; the
   failure text names the rebuild command.
2. **The gate tools write theirs when they reach their result step** — `vertical-cost` (measured or
   INVALID), `gpu-encode-budget` (PASS, INVALID rows or setup ERROR) and `soak-link` (PASS, FAIL or
   an internal error). A missing document therefore always means "the tool never got there"
   (timeout/crash), never "the measurement was invalid": invalid *measurements* still produce a
   document that says so. Read the file only after the child has exited, and treat a missing file
   as a failed phase, not as zeroed numbers.

---

## Thresholds

Every gate number lives in one commented table at the top of `tools/bench-all.ps1`
(`$script:T`), so a threshold change is a one-line change:

| Threshold | Value | Source / why |
|---|---|---|
| `RenderWorkMeanRisePct` | `5.0` % | `AUDIT-ENCODE` §D: `PLAN-STUDIO-RENDER` shows ±5 % run-to-run on this machine. |
| `RenderCounterSlack` | `0` | Same rule as `pipeline-budget`: any new pass/copy/read-back per frame fails. |
| `RenderMaxCpuLoadPct` | `25` | Above this host CPU %, the work-mean comparison is marked n/a (counters still gate), matching `pipeline-budget -MaxCpuLoad`. |
| `PreviewRatioMax` | `1.15` × ring | `AUDIT-PREVIEW` C1/C2 acceptance. A pre-C1 build reports ~2.0 and fails **by design**. |
| `PreviewFrozenPairsMax` | `2` | More than two consecutive non-advancing 250 ms stats samples is "frozen" (the C2 regression). |
| `PreviewMinSamples` | `3` | Fewer measured samples than this cannot be judged. |
| `Vertical3dRisePp` | `+2.0` pp | `GPU-BUDGET`: per-run counter noise is ±2 pp. |
| `VerticalMsRisePct` | `5.0` % | The engine's own vertical-compose ms is the stable number. |
| `Encode3dRisePp` | `+2.0` pp | Same ±2 pp counter noise for the app's 3D engine instance. |
| `LinkP95Ms` / `LinkMaxMs` | `250` / `500` ms | `soak-link`'s enforced limits (the tool's own contract). |
| `LinkP95AdvisoryMs` / `LinkMaxAdvisoryMs` | `60` / `120` ms | `AUDIT-LINK` §3's "investigate if" bound; recorded as an advisory, not a gate. |
| `BusyGpuPct` | `60` % | `soak-av`'s host-quiet rule. |
| `BusySampleSeconds` / `BusySamplesMin` | `10` / `6` | Sample nvidia-smi for ~10 s; ≥ 6 busy seconds refuses to measure. |

What fails the gate:

- any `pipeline-budget` non-zero exit;
- any `render_bench` scene whose median work mean is more than +5 % over the baseline, or whose
  compose-pass / total-pass / canvas-copy / repeat-copy / slot-copy / read-back / VP-blit / encode
  submit counts are above the baseline;
- preview compositor fps above `1.15 ×` the ring fps, a preview run that never used the engine
  ring, or frozen ring frames;
- `vertical-cost` 3D above the baseline by more than 2 pp, or its engine compose ms by more than
  5 %; `vertical-cost` measured-invalid runs (exit 2, or `verdict != PASS`) are INVALID instead;
- a `gpu-encode-budget` row with `valid = false`, a row whose soak reported `RESULT=FAIL`, or 3D
  above the baseline by more than 2 pp; a row whose soak reported `RESULT=INVALID` (busy host)
  makes the phase INVALID; a tool setup error (exit 2) fails the phase as an error;
- Link `verdict = FAIL`, or hand-off p95 > 250 ms / max > 500 ms;
- a Link `report.json` that does not describe the requested `-LinkMinutes` run (recorded length or
  audio wall span); it is re-read once, then the phase fails and nothing from it is gated;
- A/V soak `RESULT: FAIL`; `RESULT: INVALID` makes the whole run INVALID (exit 3), not PASS.

A phase listed in `-Pending` is exempt from all of the above *by explicit request*: it still runs
and is still measured, but its outcome is reported PENDING (see [Pending phases](#pending-phases)).

The numbers in the table above are unchanged by the JSON migration: only the *source* of each
number changed (a result document instead of a formatted line).

---

## Pending phases

`-Pending <phase[,phase]>` is an explicit, visible escape hatch for a phase whose gate is known to
be wrong or parked while the rest of the suite is still useful — for example the preview C1/C2 fix
is parked (`docs/wip/perf/PREVIEW-CADENCE-ATTEMPT.md`), so `preview`'s `compositor fps <= 1.15 x
ring` gate fails on the current tree. It does **not** relax the threshold and it does not skip the
phase.

- The listed phase still runs and its numbers are recorded exactly as usual (render rows, work
  mean/counters, the preview ratio, vertical/encode/link/soak values, tool JSON paths).
- Its threshold outcome is reported **PENDING** instead of PASS/FAIL (`phases.<name>.status =
  PENDING`, `phases.<name>.pending = true`) with the reason `explicitly pended by -Pending` in the
  phase detail. What would have gated is kept in `pendingNotes[]` and printed as `PENDING: …`
  lines, so no number is hidden.
- PENDING never fails the run and never changes the gate status or the exit code.
- Inside a pended phase, `renderBench.<scene>.status` and `preview.status` also say PENDING for
  harness threshold results; the tool's own verdict inside the data (`link.result`, `soak.result`,
  …) stays what the tool measured.
- A pended phase's data is **not written into a new baseline** (`-UpdateBaseline` with `-Pending`
  is allowed, but only the phases that were actually gated are recorded).
- An unknown phase name is a preflight error (exit 2), so a typo cannot silently leave a gate
  armed. `-DryRun` prints the requested list.
- The final line always carries `pending=<names|none>` (the phases actually pended); the run JSON
  records top-level `pending[]` (actually pended) and `params.pending` (what was requested); the
  Markdown report gets a PENDING row plus a prominent PENDING note.

**Never use `-Pending` for a release run.** A release run must have both `pending[]` and
`params.pending` empty, and the release checklist should assert that (or `pending=none` on the
final line for the mode that was run). Pending a phase records "this gate is not being enforced",
not "it passed".

---

## Baseline policy

- **Machine-specific.** The baseline stores a machine key: GPU name, driver, OS build, theme and
  window size. `-Runs`, `-WarmupSec`, `-MeasureSec` and the `render_bench` priority are recorded too
  so a run with different timings is visible in the report.
- **Compare only on the same key.** On a mismatch the tool prints `not comparable: <diff>`, marks
  every baseline-relative check as not run, and does **not** fail. `-AllowMachineChange` overrides
  (with a printed reason).
- **Missing baseline** = measure and report only (absolute gates still run). The baseline-relative
  checks need `-UpdateBaseline` on this machine first.
- **Updating is a product decision.** `-UpdateBaseline` re-records the baseline and prints a
  warning. It must be justified with a before/after table (`GPU-BUDGET.md` §3, §6 of the PR), never
  used to make a regression disappear. The JSON is the authoritative record; the Markdown report is
  for humans.
- **Two baselines, on purpose.** `render_bench` rows are compared against this tool's baseline
  (which includes the `studio` scene and stores the counters it gates). `pipeline-budget` keeps its
  own `tools/pipeline-budget-baseline.json` and its own comparison logic; the tool re-runs it rather
  than duplicating its rules.
- **Recorded only when valid.** A scene that failed measurement is not written into a new baseline.
  A `vertical-cost` run is recorded only when its JSON verdict is `PASS` with all three states; an
  encode row only when it is `valid` and its soak was not `INVALID`; a phase that did not run is
  omitted, and a phase pended by `-Pending` contributes nothing. The baseline stores this tool's
  own row names (the schema-versioned `ferrous.bench-all.baseline` keys), which are fed from the
  tools' JSON field names — see the mapping tables above. Changing where a number comes from never
  changes its key in a baseline.

---

## Isolation and determinism

- Every launched app/preview run gets a fresh profile/config/log directory **under `-OutDir`**:
  - preview: `--verify-dir <OutDir>\temp\<stamp>\preview-N\verify`, which makes `main.cpp` put the
    profile store, layout and engine log there (never `%APPDATA%`);
  - A/V soak: `-WorkDir <OutDir>\temp\<stamp>\soak-av` plus its own fresh Qt profile store;
  - `vertical-cost`: `-OutDir <OutDir>\logs\<stamp>\vertical-cost` (its per-state stores and the
    JSON result; the tool removes the stores itself and keeps the JSON);
  - `gpu-encode-budget`: `-OutDir <OutDir>\logs\<stamp>\encode-budget` (row soak logs + JSON) and
    `-WorkDir <OutDir>\temp\<stamp>\encode-budget` (one isolated soak config per row);
  - `pipeline-budget` and `render_bench` scratch get `TEMP`/`TMP` pointed at
    `<OutDir>\temp\<stamp>\tmp`.
  `-KeepTemp` keeps all of it (and is forwarded to `vertical-cost -Keep`); the default removes the
  temp tree after the run. Raw stdout/stderr logs and the tool JSON documents stay in
  `logs\<stamp>\` either way.
- Every Qt launch uses `--theme graphite` and the same `--window-size`.
- `render_bench` runs at `High` process priority (the same choice
  `tools/pipeline-budget.ps1` makes and `AUDIT-ENCODE` §D specifies for the first baseline), so
  desktop scheduler noise is less likely to trip a work-mean comparison; the priority is recorded
  in the result and baseline.
- `--bench` adds its own moving Test Pattern fixture, so the ring publishes new frames;
  `render_bench` builds its own deterministic scenes; `vertical-cost` seeds a controlled
  colour/test-pattern profile.
- Reduced motion is an OS accessibility setting (`Theme.reduceMotion` follows Windows' "Show
  animations"). The tool records the value the shell logged (`reduce motion: on|off`) but cannot
  and must not change the operator's OS setting. Compare like with like.
- Only one Ferrous process exists at a time. The tool refuses to start when `ferrous_qt.exe` is
  already running (single-instance lock + one global recording hotkey) unless `-AllowRunning`.

---

## `-DryRun` is side-effect free

`-DryRun` prints, for the selected mode:

1. the effective parameters (including any `-Pending` list), the output folder and the baseline path
   (plus whether it exists, what its `capturedAt`/`gitSha` are, and whether `-UpdateBaseline` would
   replace it);
2. every command line, with the same argument builders the real run uses (including `--json` /
   `-Json` targets and `-HidePanel` when set);
3. the result documents each phase consumes, with their schema names and field paths;
4. the full threshold table;
5. the preconditions a real run would check.

It executes **nothing**: no `cargo`, no `cmake`, no `nvidia-smi`, no `git`, no app, no child
`pwsh`. (The git SHA is read from `.git/HEAD` and the ref file directly, not by spawning `git`, so
`-DryRun` also works in a worktree and next to a running soak.) It reads the baseline JSON
read-only. There is no `Invoke-Expression` anywhere in the tool; every child is started with a
quoted argv array and an explicit environment.

---

## Result document

`run-<utcstamp>-<gitsha>.json` (schema `ferrous.bench-all`, version 1):

| Key | Contents |
|---|---|
| `params` | runs, warmup/measure seconds, link/av minutes, theme, window size, `hidePanel`, `pending` (requested), out dir. |
| `machine` / `machineKey` | machine name, OS build, CPU, GPU name/driver/memory, theme, window size, observed reduce-motion. |
| `hostBusy` | nvidia-smi samples, busy count, longest busy stretch, max 3D/encoder %, note. |
| `pending` / `pendingNotes` | the phases whose threshold outcome was actually reported PENDING (empty on a good run) and what would have gated in each. |
| `baseline` | path, found, updated, comparable, allow-machine-change, reason. |
| `phases.<name>` | `status` (PASS/FAIL/INVALID/**PENDING**), `pending` (bool), `seconds`, `log`, `detail`, `data`. |
| `renderBench.<scene>` | median row (work mean/p95/p99/max, compose GPU, frame interval, lagged, passes, copies, read-backs, sessions, VRAM, studio rows), every run, the baseline row and the % delta; `json` (median run's `ferrous.render-bench` file) and `jsonFiles` (every run's). |
| `preview` | per-run compositor/ring fps, ratio, first/last frame counter, frozen pairs, path, generation; median ratio; limit. |
| `vertical` | vVisible / vClosed / vFloor 3D avg/max, samples, H-live, V-frames, engine compose ms; `verdict`, `invalid[]`, `json` (the `ferrous.vertical-cost` file). |
| `encode` | one row per encoder: 3D avg/max, VideoEncode, validity, note, `engineSessions`, `soakResult`, `soakLog`, `engineLog`. |
| `encodeBudget` | the `ferrous.gpu-encode-budget` verdict, exit code, `error`, work dir and JSON path. |
| `link` | `ferrous.soak-link` verdict/exit code/checks, hand-off p50/p95/max/samples, queue p95/client/limit/cuts, audio ratio/connected/down/wall/sessions, rates, memory slope, `runMinutes`/`runSeconds`, `matchesRun`/`runMismatch[]`, `json` + report path. |
| `soak` | result, container/measured duration, frames vs expected, shortfall %, PTS gaps and largest, A/V delta, host quiet, report path. |
| `gate` | `status` (`PASS`/`FAIL`/`INVALID`), `failures[]`, `invalid[]`. |

A refusal (busy host, missing binary, another shell running) still writes a JSON where possible,
with `gate.status = INVALID`, the sampled machine, and the error — never a fabricated phase result.

---

## What this suite deliberately does not cover

- **`gpu-probe.ps1` per-phase GPU attribution.** Interactive by design (key-marked phases). Run it
  by hand; `GPU-BUDGET.md` §3 requires it for a real before/after.
- **PIX / GPUView per-pass cost**, `VideoProcessorBlt` ms, NVENC first-packet latency. Requires a
  GPU capture tool, not a console parser.
- **Pixel/quality parity** (SSIM/VMAF). Needs captured frames and a reference; `--verify` and
  `tools/bench-all` only assert counters and cadence.
- **The full `--verify` evidence run** (one `ferrous_qt` at a time). That is the merge gate's
  separate tier (`docs/QT-CI.md`); this tool does not run it. Its loudness cases (452–455, below) are
  part of that tier, not of any phase here.
- **CPU compositor rows** (`render_bench … cpu …`), projector rows (`pipeline-budget -Projectors`),
  and startup/launch budgets (`STARTUP-UI-BUDGET.md`). Run those directly.
- **Two-PC Link behaviour.** The soak is loopback: one clock, no NIC. `AUDIT-LINK` §5 keeps the
  networked checks open.
- **HDR/10-bit output, device-loss soaks, fault injection**, and long-term memory trends beyond the
  2-minute Link run / 30-minute A/V run.
- **Measuring the current app's absolute GPU cost** outside the listed scenes. `vertical-cost` and
  `gpu-encode-budget` are the only process-3D numbers here; `gpu-probe` is the general tool.

---

## Things in the existing tools that made automation awkward

1. **No machine-readable verdict from any gate** — **fixed.** `vertical-cost`, `gpu-encode-budget`
   and `soak-link` take `-Json <path>`, and `render_bench` takes `--json <path>`; each writes a
   schema-versioned document (`ferrous.vertical-cost`, `ferrous.gpu-encode-budget`,
   `ferrous.soak-link`, `ferrous.render-bench`, all version 1). The harness now reads those, so a
   formatting change to a table is no longer a breaking change. `soak-av` and `pipeline-budget`
   still have no JSON result and are still read from their text. **Still open:** `soak-av`'s
   `-Json` (its report is the only source of the container/frames/PTS/A-V facts).
2. **`render_bench` had no `--json`, no warm-up argv, and its `studio`/`projector*` rows are outside
   `pipeline-budget`'s six scenes** — **fixed.** `--warmup <sec>` replaces the hard-coded 3 s
   `sleep` (the example's default is still 3) and `--json <path>` carries per-frame work,
   frame-interval, compose GPU, the pipe counters, and the studio/projector rows as typed fields.
   `-WarmupSec` now applies to `render_bench` and the preview window with the same value.
3. **`vertical-cost` never set an exit code and had no output folder** — **fixed.** It takes
   `-OutDir`/`-Json`, discovers the Qt bin (`-QtBinDir`, else `QT6_DIR`/`QTDIR`/`qmake`) instead of
   hard-coding it, cleans its own per-state stores unless `-Keep`, and exits `0` measured / `2`
   invalid-or-not-measured. The harness maps exit 2 to INVALID.
4. **`gpu-encode-budget` discovered its own soak output by scanning `%TEMP%`** — **fixed.** It takes
   `-WorkDir` (printed and recorded), reads the engine log from that row's own folder, takes
   `-OutDir`/`-Json`, sets each row's `FERROUS_*` overrides inside that row's job process only, and
   returns the row objects (`valid`, `soakResult`, `engineSessions`, note, log paths).
5. **`soak-link` had no JSON summary** — **fixed.** It writes `report.json` beside `report.txt` with
   every check's status, the key numbers and `RESULT`, prints both paths, and takes `-Json` to move
   it. The human report and its gate numbers (p95 250 / max 500 ms) are unchanged; the advisory
   (60 / 120 ms) is still recorded separately. Its memory criterion is still `UNMEASURED` under two
   minutes, so a 2-minute Full run still cannot gate memory.
6. **`soak-av -HidePanel` was only applied inside the Qt encoder-seed branch** — **fixed.** The
   block is now outside that branch and applies to every Qt soak with or without `-Encoder`; the
   harness can pass it (`bench-all -HidePanel <name>`) and does so only when asked. Its report path
   still depends on the container the Qt shell actually wrote (`<Output>.report.txt` for `.mkv`,
   `<stem>.mp4.report.txt` for mp4), so the suite still resolves `soak.*.report.txt` in its own
   soak folder instead of assuming the extension.
7. **The Qt `--bench` run is fixed at 8 seconds** by a `Main.qml` timer, and the compositor counter
   is 1 Hz (≈8 samples, fewer after warm-up) while the ring counter is 4 Hz. `WarmupSec + MeasureSec`
   therefore cannot be honoured there. A `--bench-seconds <n>` flag would make the preview phase
   comparable with the rest of the matrix. (Still open; the preview stays log-parsed.)
8. **`pwsh -File` passes a comma list as one literal token.** `pipeline-budget -Scenes` and
   `gpu-encode-budget -Rows` each split their own list by hand; this tool must therefore forward
   `-Rows nvenc,x264` as a single token and rely on the child's split. A `[string[]]`-safe invocation
   style (or `-Scenes a -Scenes b`) would remove the trap.
9. **`gpu-probe` is interactive by design.** Its key-marked phases cannot be reproduced headlessly;
   the suite says so instead of pretending to automate it. This stays true: the probe is run by
   hand, and the suite does not sample it.
10. **Reduced motion is read from the OS once at startup** (`SystemParametersInfoW`), with no argv
    or profile override, so a headless run cannot force it. The suite records the observed value.
11. **The console formatters took a digit as a format string.** `Format-Num`'s second parameter is a
    .NET custom format string, but many call sites passed `1` or `3`; those are *literal text* in a
    format string, so the line printed the digit instead of the value (this is what made a healthy
    2-minute Link soak print `3 x nominal over 1 s`). Fixed at every call site (`'0.0'`, `'0.000'`).

---

## Verify-harness loudness cases (the tier this tool does not run)

The loudness lane's bridge (`MixerBridge`) is covered by the Qt evidence run, not by a bench phase.
`ui-qt/VerifyHarness.qml` cases 452–455 sit after the documented stream-health/toast cases
(448–451, unchanged) and before `finishVerify("end")`, which now lives in 455:

| Case | What it asserts (every stop has a named `[verify] assert:` line) |
|---|---|
| 452 | logs `mixerBridge.loudnessReport()` before and after `setLoudnessTargetPreset(0)`; preset 0 target `-14`, preset 0 selected, label `Streaming -14`; the state rule and the clip rule below |
| 453 | report at `-14` and at `-23` from the same tick; preset 1 target `-23` / label `Broadcast -23`; `delta(-23) − delta(-14) = 9 LU` when a reading exists (not asserted without one) |
| 454 | `setLoudnessTargetPreset(2)` keeps the number and takes the label (`Custom -23`) |
| 455 | from Broadcast, `setLoudnessTarget(-18)` selects preset 2 / `Custom -18`; then restores preset 0 (`Streaming -14`) and ends the run |

Both shared rules read the bridge's own report and never invent a reading:

- **state** — measured only while `available && master.integratedValid && !master.stale`; then
  `|deltaLu| <= 1` is `onTarget`, below is `quiet`, above is `loud`. With no reading the state must be
  `unknown` with a delta of 0, so the fixture having no audio is a pass and a stale/absent reading
  can never read "On target".
- **`peaksClipping`** — exactly `available && master.truePeakValid && !master.stale &&
  master.truePeak > -1` dBTP (the limiter's -0.8 dB ceiling alone does not raise it).

The run is deterministic: the verify path already hands `MixerBridge` an isolated
`mixer-settings.ini` (`main.cpp`), and 455 restores preset 0 anyway. Expected suite length grows by
four stops (452–455); the a11y focus-chain count is read from the run's own
`[verify] a11y focus chain:` line rather than assumed, because this lane adds no focusable QML.
