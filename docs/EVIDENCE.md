# Evidence: one command, one pinned build

`tools/evidence.ps1` is the release evidence run. It refuses to start on a stale build or a busy
machine, runs the gates and measurements in order, pins everything to one git revision and one set
of binaries, and writes `EVIDENCE.md` + `evidence.json` with every raw artefact path.

```powershell
# normal run (10 min soaks)
pwsh -NoProfile -File tools/evidence.ps1

# release run, named folder
pwsh -NoProfile -File tools/evidence.ps1 -SoakMinutes 30 -OutDir D:\perf\evidence\release-1.1.6

# the two-PC Link checklist report, when it exists
pwsh -NoProfile -File tools/evidence.ps1 -SoakMinutes 30 `
  -TwoMachineLink D:\perf\evidence\link-2pc\report.json

# plan only: every stage, command, gate source and expected artefact; runs nothing
pwsh -NoProfile -File tools/evidence.ps1 -DryRun
```

The run is **not** a replacement for the individual tools: it calls them and records what they
report. Every threshold below is the tool's own; this wrapper invents none.

Default output is `D:\perf\evidence\<yyyyMMdd-HHmmss>` (or `%TEMP%` when `D:` is absent). The
folder must be outside the repository: an evidence file inside it would change `git status` and
invalidate the run.

### Options

| Option | Meaning |
|---|---|
| `-Stages gate,bench,...` | run a subset; `summary` must be last. The default is all six. |
| `-BenchSeconds 10` | measured seconds per bench row (warm-up 3 s on top). The budget stage keeps its own 10 s × 3-run baseline. |
| `-SoakMinutes 10` | soak-app + soak-link minutes; use `30` for a release run. |
| `-OutDir` | evidence folder, outside the repo. |
| `-TwoMachineLink <report>` | attach the two-PC Link result (normally `tools/link-pair.ps1`'s `link-pair.md`); the row is PASS only if the file contains `RESULT=PASS` (or `"result":"PASS"`). |
| `-Note "..."` | operator explanation (e.g. an intentional pass/copy change) written into `EVIDENCE.md`/`evidence.json`. |
| `-Force` | keep collecting after a failed stage. The summary is still FAIL. |
| `-SkipGpuCheck` | non-NVIDIA escape hatch; the run is INCOMPLETE. |
| `-DryRun` | print the plan, commands, gate sources and artefacts; run/create nothing. |

A one-machine run deliberately ends **INCOMPLETE** because the two-machine Link row is SKIPPED.
Attach the checklist report for that stage; every other stage must be PASS for a PASS result.


---

## 1. Prerequisites — refusal, not a partial run

Before any stage, the wrapper checks all of these and **refuses with `REFUSED.txt` (exit 1)** if
any fails. A refusal is not a partial evidence run; no stage has started.

| Check | Refuses when | Why |
|---|---|---|
| another instance | `ferrous.exe` or `ferrous_qt.exe` is running when a GPU stage is selected | the single-instance lock and one global hotkey; its frames would land on the same GPU and confuse the foreground window |
| another encoder | `ffmpeg`, `obs64`, `obs32` or `HandBrakeCLI` is running when a GPU stage is selected | the GPU encoder/CPU must be free for the encode probe and the soaks |
| GPU idle | `nvidia-smi` says another compute process holds memory, or `utilization.encoder > 1 %` | every GPU number in the run is invalid if another encode is active |
| tools | a tool the selected stages use is missing (`cargo`/`git` always; `nvidia-smi` for GPU stages; `ffmpeg`/`ffprobe`/`robocopy` for probe/soak) | the stages need them; `nvidia-smi` is skipped only with `-SkipGpuCheck`, which makes the result INCOMPLETE |
| build freshness | the classic or Qt exe is older than the newest source file | a stale tree silently proves the wrong binary |
| baseline | `tools/pipeline-budget-baseline.json` is missing when the budget stage is selected | the budget gate has nothing to compare with |
| one run | `.evidence.lock` is held by a live PID | two evidence runs cannot share the GPU/desktop |
| output location | `-OutDir` is inside the repository | writing evidence would change the git state mid-run |
| tree change | `git HEAD`, the `git status --porcelain` hash, or an app binary's size/timestamp changes between stages | a mid-run edit makes the whole run invalid (FAIL) |

`-SkipGpuCheck` is the escape hatch for a non-NVIDIA host. It records the GPU-idle prerequisite as
SKIPPED and makes the summary INCOMPLETE, never PASS.

The **newest source** is computed from `app/src`, `app/build.rs`, `app/Cargo.toml`,
`crates/*/src` and `*/build.rs`, `ui-qt` (excluding `build*`), `include`, `vendor`, and the root
`Cargo.toml`/`Cargo.lock`/toolchain files. `tools/` and `docs/` do not make a build stale.

---

## 2. The stages

Run in this order. `-Stages gate,bench` selects a subset; `summary`, when selected, must be last.
A failed stage stops the run unless `-Force`; later stages are then reported
`SKIPPED (previous stage failed)`, and the summary is FAIL. `-Force` collects more evidence but
never turns a failure into a pass.

### `gate` — the tree is mechanically sound

| Command | Gate source |
|---|---|
| `cargo fmt --all -- --check` | `CLAUDE.md` Commands |
| `cargo clippy --workspace --all-targets -- -D warnings` | `CLAUDE.md` Commands |
| `cargo test --workspace` | `CLAUDE.md` Commands |

Each command's full output is written verbatim to `gate\fmt.txt`, `gate\clippy.txt`,
`gate\test.txt`; the first failure stops the gate stage. This proves the tree compiles, the
lints are clean and the tests pass on this commit. It does **not** prove the §7 runtime
invariants (bounded queues, no render-thread block); those are measured by the bench/budget and
exercised by the soaks, see §5.

### `bench` — the render rows

Builds `render_bench` from the same tree, then runs the seven rows the evidence brief names:

| Row | Command (env + args) | JSON |
|---|---|---|
| `static` | `render_bench.exe <BenchSeconds> gpu static --warmup 3 --json static.json` | `bench\static.json` |
| `heavy` | `... heavy ...` | `bench\heavy.json` |
| `filters` | `... filters ...` | `bench\filters.json` |
| `ring@60` | `$env:FERROUS_BENCH_RING_FPS=60; ... ring ...` | `bench\ring-60.json` |
| `ring@30` | `$env:FERROUS_BENCH_RING_FPS=30; ... ring ...` | `bench\ring-30.json` |
| `encode` | `... encode ...` | `bench\encode.json` |
| `encode4k` | `... encode4k ...` | `bench\encode4k.json` |

`BenchSeconds` defaults to 10 (the budget's own baseline is 10 s × 3 runs; the bench stage is one
run per row plus a 3 s warm-up). The JSON is the raw artefact; the summary table reads
`frame.workMs.mean`, `frame.intervalMs.mean`, `pipe.passesPerFrame.total`,
`pipe.copiesPerFrame`, `pipe.readbacksPerFrame.total`, and shows the baseline work mean when the
scene is in `pipeline-budget-baseline.json` (otherwise `NEW <measured>`). A row whose scene is not
in `render_bench` is reported SKIPPED, not invented. This closes the row measurements of the
render audits (see §5).

### `budget` — the non-regression gate

```powershell
pwsh -NoProfile -File tools/pipeline-budget.ps1 -Csv <out>\budget\rows.csv `
  -BaselinePath tools\pipeline-budget-baseline.json
```

The tool is the gate: exit 0 clean, 2 regression, 1 tool/configuration error. The committed
baseline's own tolerances are used to label each row (work `+20 %`; compose `+0.5 ms`; passes,
copies and read-backs have **zero** tolerance). The summary table is
`baseline -> measured` for work, passes, copies and read-backs; a scene without a baseline row is
`NEW <measured>`, never a silent pass. A non-zero exit fails the stage. The new pass/copy/read-back
counters are the structural half of §7; an explained increase must be put in `-Note` and in the
review, not hidden.

### `probe` — the live UI/capture/encode probes

Each script brings up the app itself, forces its window to the foreground, and the wrapper saves
one screenshot while it runs. The gate is the script's own header; the wrapper does not retune it.

| Probe | Command | Gate / what it proves |
|---|---|---|
| idle | `tools\idle-probe.ps1 -Exe <classic> -Minutes 1 -OutDir <probe>\idle` | idle-closed GPU mean ≤ 0.25 % PASS, ≤ 1.0 % WARN, > 1.0 % FAIL; idle-open and mouse-sweep deltas (POLISH-LEDGER §3) |
| hover | `tools\hover-probe.ps1 -Exe <classic> -OutDir <probe>\hover` | informational: idle/hover means and the delta; no pass/fail gate |
| cursor | `tools\cursor-probe.ps1 -Exe <classic> -OutDir <probe>\cursor` | pointer-only publishes > 0, published 0/s, copies 0.0/frame, no `POINTER_STALL`/`cursor:` failure |
| encode | `tools\encode-probe.ps1 -Exe <qt> -BenchExe <render_bench> -OutDir <probe>\encode -Keep` | the encode probe's own gates (record/report facts, 4K row, encoder speed) |

A setup failure or a refusal (exit 3/4, `RESULT=REFUSED`) is `SKIPPED (reason)` and makes the run
INCOMPLETE. A measured gate failure (`RESULT=FAIL`) is FAIL. A WARN is not a PASS. `-Keep` on the
encode probe keeps the recording and the engine log as evidence.

### `soak` — the long run

```powershell
pwsh -NoProfile -File tools\soak-app.ps1 -Exe <qt> -Minutes <SoakMinutes> -OutDir <soak>\app -Keep
cargo build --release -p ferrous-link --example link_soak
pwsh -NoProfile -File tools\soak-link.ps1 -Minutes <SoakMinutes> -Output <soak>\link -Keep
```

`SoakMinutes` defaults to 10; a release run uses 30. `soak-app` runs one real `ferrous_qt.exe`
through scene switches, transitions, record start/stop, the vertical companion and the preview,
and gates lifecycle/recording/stream/log health. `soak-link` runs the real Link sender/receiver
loopback and gates connection clearing, reconnect, stale frames, static/animated encode rate,
memory slope and latency.

The **two-machine Link** row is `SKIPPED (needs a second PC)` and makes the summary
INCOMPLETE unless `-TwoMachineLink <report>` attaches a `docs/wip/link-soak/CHECKLIST.md`
result that contains `RESULT=PASS` (or `"result": "PASS"`). The loopback soak cannot prove a
network, a NIC queue or a second clock; the checklist is the only evidence for those.

### `summary` — the claim

Writes:

- `EVIDENCE.md`: build identity, prerequisites, one table per stage (metric/baseline/measured/
  verdict), each stage's status and commands, the raw artefact list, `RESULT=PASS|FAIL|INCOMPLETE`.
- `evidence.json`: the same data as objects, every stage's headers/rows/commands/artefacts, git
  HEAD/dirty hash, GPU, app/tool binary SHA-256s, parameters and every raw artefact full path.

`RESULT` is computed, not edited:

| Situation | RESULT |
|---|---|
| any stage FAIL | FAIL |
| any stage WARN | FAIL (a warning is not a pass) |
| any stage SKIPPED, GPU check skipped, or the two-machine row missing | INCOMPLETE |
| every selected stage PASS and the tree stayed put | PASS |

A missing selection is not a SKIPPED row (it was not requested); the default run selects all
stages.

---

## 3. Determinism

Up front the wrapper records:

- `git rev-parse HEAD`, the `git status --porcelain` text/count and a SHA-256 of that text;
- size, LastWriteTime and SHA-256 of `target\release\ferrous.exe` and
  `ui-qt\build\ferrous_qt.exe` (the pinned app build); the render_bench/link_soak binaries are
  recorded at summary time because their stages build them from the same tree;
- the newest source file and the GPU name/driver.

Before every stage it re-reads the git state and checks the app binaries. If HEAD, the dirty hash,
the size or the timestamp changed, the run is marked FAIL and stops: a mid-run edit invalidates
the evidence. The evidence folder must be outside the repository for the same reason.

GPU clocks, temperature and background desktop load still move the numbers; the budget's own
quiet-host rule (`maxCpuLoadPercent` 25) and its run-to-run tolerance are why the gate uses
passes/copies/read-backs as the strict check and work time with a tolerance.

---

## 4. Honesty rules in code

- **SKIPPED (reason)** — a stage or row that cannot run (setup/refused probe, missing link_soak,
  no second PC, `-SkipGpuCheck`) is never PASS; the summary is **INCOMPLETE**.
- **NEW** — a metric without a baseline is printed with its number and `NEW`, never passed. This
  applies to budget scenes with no baseline row and to the hover probe's numbers.
- **WARN is not PASS** — a `WARN` stage makes the summary FAIL, so a release cannot quote a
  warning as clean.
- **Failures are verbatim** — gate logs keep the full output; the stage note carries the tail and
  the artefact path.
- **The two-machine Link is a real gap** — the loopback soak passes are labelled as loopback; only
  `-TwoMachineLink <link-pair.md>` can make that row PASS. `tools/link-pair.ps1` produces it on the
  pair (`docs/LINK-PAIR.md`); a `-Role both` loopback run of that tool is a rehearsal, not evidence.
- **No thresholds are invented here** — every limit is cited in the table above and belongs to the
  tool/baseline named with it.

---

## 5. What each stage closes in the audits

| Stage | Findings / numbers it closes |
|---|---|
| gate | the mechanical floor for every claim: format, lints, workspace tests (`CLAUDE.md` Commands); the §7 invariants that have unit tests |
| bench | `docs/wip/perf/AUDIT-RENDER-PIPELINE.md` R1/R2 (`ring@60`/`ring@30`: compose passes halve with the rate, publication costs no copy/read-back), B3/B4 static/damage rows, `AUDIT-PREVIEW.md` preview cost rows, `AUDIT-ENCODE-OUTPUT.md` `encode`/`encode4k` shapes, `docs/BENCHMARKS.md` |
| budget | `docs/PIPELINE-BUDGET.md` and `tools/pipeline-budget-baseline.json`: passes/copies/read-backs unchanged (zero tolerance) and work within the baseline's `workRelative`; `GPU-BUDGET.md`'s no-new-GPU-work rule; the brief §6 metrics and the structural part of §7 |
| probe | `POLISH-LEDGER.md` §3 idle budget and F1/F2/F4 (idle/hover/mouse-sweep), `docs/wip/perf/IDLE-PROBE.md`, `docs/wip/perf/CURSOR-OVERLAY.md`, `docs/wip/perf/AUDIT-ENCODE-OUTPUT.md` and `AUDIT-STREAM-RECORD-REPLAY.md` for the encode path |
| soak | `docs/wip/perf/SOAK-APP.md`, `docs/wip/link-soak/REPORT.md`, `docs/wip/link-protocol/AUDIT.md` and `docs/wip/link-reliability/AUDIT.md`; the lifecycle/queue/latency criteria those documents define; `docs/wip/link-soak/CHECKLIST.md` for the two-PC gap |
| summary | a traceable answer to “which run, which commit, which binary, which raw file”; it does not add a metric |

The brief's §6 metrics are the table columns (work mean, fps, passes, copies, read-backs, soak
health), and §7's invariants are covered where they are observable: bounded queues/latency by the
Link soak, no render-thread block by the idle/hover probes and the budget counters, same-LUID
encoders by the bench/encode rows. An invariant with no instrument is listed as not proven below.

---

## 6. What still cannot be proven on one machine

- **Platform authentication and ingest health.** The destination probe's TCP accept is not an
  RTMP/WHIP handshake and cannot validate the key. No Twitch/YouTube API is used.
- **A real network.** The Link soak is loopback; NIC queues, jitter, packet loss and a second clock
  need the two-PC checklist (`docs/wip/link-soak/CHECKLIST.md`).
- **Other GPUs, drivers, CPUs and Windows builds.** This is one machine. `docs/HARDWARE.md` is the
  matrix; a result here does not generalise.
- **Long-duration stability.** 10 or 30 minutes is a sample, not a multi-day leak test.
- **OBS parity and subjective quality.** Those need the OBS run and the SSIM/VMAF procedure in
  `docs/BENCHMARKS.md`; the wrapper does not run OBS.
- **The Qt preview mask's per-phase `gpu-probe` (U14) and `STARTUP-UI-BUDGET.md` phases.** Those
  are separate `tools/gpu-probe.ps1`/startup measurements; this run's probe stage covers the
  classic app's idle/hover/cursor and the encode path, and the soak covers Qt's steady state.
- **A WRITE-after-start claim for every failure mode.** The probes exercise the paths they know;
  a code path with no probe remains a code review/test claim, not a measured one.

If the owner needs one of these for a release, attach it to the run folder and say so in
`evidence.json`'s `note` (or `-Note`), but do not change `RESULT` to PASS for a gap that the
wrapper itself marks INCOMPLETE.
