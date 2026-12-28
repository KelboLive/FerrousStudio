# Evidence: one command, one pinned build

> The measuring scripts still have options for an interface that was removed in December 2026 (`-Shell qt`,
> `ferrous_qt.exe`, `ui-qt`). Ignore those: the app is `app/`, and the scripts pick it by default.

`tools/evidence.ps1` is the release evidence run. It refuses to start on a stale build or a busy
machine, runs the gates and measurements in order, pins everything to one git revision and one set
of binaries, and writes `EVIDENCE.md` + `evidence.json` with every raw artefact path.

```powershell
# normal run (10 min soaks)
pwsh -NoProfile -File tools/evidence.ps1

# release run, named folder
pwsh -NoProfile -File tools/evidence.ps1 -SoakMinutes 30 -OutDir D:\perf\evidence\release-1.1.6

# a merge: the mechanical gate plus the 1-minute Link soak (~gate + 2 min)
pwsh -NoProfile -File tools/evidence.ps1 -Stages gate,link,summary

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
| `-Stages gate,bench,...` | run a subset; `summary` must be last. The default is all seven. |
| `-BenchSeconds 10` | measured seconds per bench row (warm-up 3 s on top). The budget stage keeps its own 10 s × 3-run baseline. |
| `-LinkMinutes 1` | the `link` stage's loopback soak length (default 1 min; ~65–95 s wall clock with the build). The `soak` stage's link row stays the long sample. |
| `-SoakMinutes 10` | soak-app + soak-link minutes in the `soak` stage; use `30` for a release run. |
| `-OutDir` | evidence folder, outside the repo. |
| `-TwoMachineLink <report>` | attach the two-PC Link result (normally `tools/link-pair.ps1`'s `link-pair.md`); the row is PASS only if the file contains `RESULT=PASS` (or `"result":"PASS"`). |
| `-Note "..."` | operator explanation (e.g. an intentional pass/copy change) written into `EVIDENCE.md`/`evidence.json`. |
| `-Force` | keep collecting after a failed stage. The summary is still FAIL. |
| `-SkipGpuCheck` | non-NVIDIA escape hatch; the run is INCOMPLETE. |
| `-DryRun` | print the plan, commands, gate sources and artefacts; run/create nothing. |

A **default** run (which includes `soak`) deliberately ends **INCOMPLETE** because the two-machine
Link row is SKIPPED. Attach the checklist report for that stage; every other stage must be PASS for a
PASS result. A merge subset without the `soak` stage (`-Stages gate,link,summary`) can be PASS: it
proves the loopback Link gates, not the pair, and the summary says so.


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

### `link` — the fast loopback Link soak (the merge gate's Link row)

```powershell
cargo build -p ferrous-link --example link_soak
pwsh -NoProfile -File tools\soak-link.ps1 -Exe <link_soak (dev)> -Minutes <LinkMinutes> `
  -Codec jpeg85 -Output <out>\link\soak -Keep
```

No GPU, no app and no desktop: it starts a real `LinkSender` and `LinkReceiver` on `127.0.0.1` and
runs the same gates the 10-minute soak does. The binary is the **dev** build (`target\debug`) — this
workspace's dev profile is `[optimized + debuginfo]`, so a loopback smoke measures the same code
without a release build; only a throughput measurement needs release (the `soak` stage still uses it).
`LinkMinutes` defaults to **1** and the stage takes **≈65–75 s warm** (the soak itself is
`LinkMinutes × 60 s`); a changed `ferrous-link` adds a debug build instead of the old ~30 s release
rebuild. The time budget is `LinkMinutes × 60 + 180 s`, and exceeding it is **FAIL** (the run started
and did not finish).

**Gates do not depend on the profile.** `soak-link.ps1` gates are counts, ratios and percentiles
(connect/reconnect seconds, stale polls, hand-off p95/max in ms, dropped/skipped counts, audio ratio,
memory slope). None is a throughput threshold, so the dev binary changes no pass/fail line.

**It refuses rather than shows a console.** `soak-link.ps1` starts the two `link_soak` processes
itself. If its `Start-Child` is the old `Start-Process` without a window style, the stage returns
**SKIPPED** with the reason before building or launching anything (section 8).

The verdict is `report.json`'s own `verdict`, never the exit code alone — `soak-link.ps1` exits 1 for
both a failed check and a setup refusal:

| Situation | Row | Stage |
|---|---|---|
| `report.json` says `PASS` and the exit is 0 | PASS | PASS |
| `report.json` says `FAIL` (the failing check names are in the detail) | FAIL | FAIL |
| the example cannot be built, or the configured binary is missing after the build | SKIPPED (reason) | SKIPPED |
| no report and the run died (crash, setup error other than "not built") | FAIL (exit code in the detail) | FAIL |
| no report, exit 1, "not built" | SKIPPED (reason) | SKIPPED |

A one-minute run leaves two of the soak's own checks UNMEASURED (`receiver memory` needs 2 minutes of
samples; the A/V offset has no timestamp) and the tool still reports PASS — that is the tool's rule and
the stage does not re-gate it. For a memory slope or a longer Link sample, run the `soak` stage (or
`-Stages link -LinkMinutes 10`).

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
memory slope and latency. Its row uses the same report-based verdict as the `link` stage, so a
failed check is FAIL and only a run that could not start is SKIPPED.

The **two-machine Link** row is `SKIPPED (needs a second PC)` and makes the summary
INCOMPLETE unless `-TwoMachineLink <report>` attaches a `docs/archive/wip/link-soak/CHECKLIST.md`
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
- **The Link stage never passes on absence** — a failed build of `link_soak`, a missing binary or a
  soak that could not start is SKIPPED with the reason; a run that produced a report is judged by that
  report (PASS/FAIL), not by its exit code.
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
| bench | `docs/archive/wip/perf/AUDIT-RENDER-PIPELINE.md` R1/R2 (`ring@60`/`ring@30`: compose passes halve with the rate, publication costs no copy/read-back), B3/B4 static/damage rows, `AUDIT-PREVIEW.md` preview cost rows, `AUDIT-ENCODE-OUTPUT.md` `encode`/`encode4k` shapes, `docs/BENCHMARKS.md` |
| budget | `docs/PIPELINE-BUDGET.md` and `tools/pipeline-budget-baseline.json`: passes/copies/read-backs unchanged (zero tolerance) and work within the baseline's `workRelative`; `GPU-BUDGET.md`'s real-GPU-cost rule (§1, §3, §6: measured trade, recorded table, fallback); the brief §6 metrics and the structural part of §7 |
| probe | `POLISH-LEDGER.md` §3 idle budget and F1/F2/F4 (idle/hover/mouse-sweep), `docs/archive/wip/perf/IDLE-PROBE.md`, `docs/archive/wip/perf/CURSOR-OVERLAY.md`, `docs/archive/wip/perf/AUDIT-ENCODE-OUTPUT.md` and `AUDIT-STREAM-RECORD-REPLAY.md` for the encode path |
| link | `docs/archive/wip/link-soak/REPORT.md`'s gates at `LinkMinutes` (default 1): connect/reconnect, stale frames, hand-off p95/max, drops, queue depth, orderer, audio ratio, encode shed — the same gates the `soak` stage runs for longer. It does not touch the two-PC gap; that stays `-TwoMachineLink`. |
| soak | `docs/archive/wip/perf/SOAK-APP.md`, `docs/archive/wip/link-soak/REPORT.md`, `docs/archive/wip/link-protocol/AUDIT.md` and `docs/archive/wip/link-reliability/AUDIT.md`; the lifecycle/queue/latency criteria those documents define; `docs/archive/wip/link-soak/CHECKLIST.md` for the two-PC gap |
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
  need the two-PC checklist (`docs/archive/wip/link-soak/CHECKLIST.md`).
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

---

## 7. The verdict contract

**The rule:** a tool that **ran and failed** is **FAIL**; a tool that **could not run** is **SKIPPED
with a reason**; nothing else may become either. A skipped stage makes the summary INCOMPLETE, never
PASS; a failed stage makes it FAIL even when a later stage is skipped.

| stage | tool | what it can return | mapped to |
|---|---|---|---|
| gate | `cargo fmt/clippy/test` | exit 0 / non-zero | PASS / FAIL (a broken tree is never a skip) |
| bench | `render_bench` | exit 0 + JSON / non-zero / scene not in the binary | PASS / FAIL / SKIPPED row **and the stage FAILs** (a harness/tree mismatch) |
| budget | `pipeline-budget.ps1` | exit 0 clean / 2 regression / 1 tool error | PASS / FAIL / FAIL; exit 0 with **no scene measured** → SKIPPED (it measured nothing) |
| probe·idle | `idle-probe.ps1` | 0 / 1 / 2 / 3 `SETUP` / 4 `REFUSED` | PASS / WARN / FAIL / SKIPPED / SKIPPED |
| probe·hover | `hover-probe.ps1` | 0 / 2 | INFO / FAIL |
| probe·cursor | `cursor-probe.ps1` | 0 / 1 / 2 / 3 `SETUP` / 4 | PASS / WARN / FAIL / SKIPPED / SKIPPED |
| probe·encode | `encode-probe.ps1` | 0 / 3 `REFUSED` / 1 `FAIL` (missing path) / 2 gates | PASS / SKIPPED / FAIL / FAIL |
| link | `soak-link.ps1` | report PASS + exit 0 / report FAIL / report PASS + non-zero / no report + 124 / no report + "not built" / any other no-report | PASS / FAIL / FAIL / FAIL / SKIPPED / FAIL |
| soak·app | `soak-app.ps1` | `soak.json` PASS + exit 0 / `soak.json` FAIL / no report + exit 3 (refused to start) / no report + exit 0 / no report + other | PASS / FAIL / SKIPPED / **FAIL** (a report that was never written is not a pass) / FAIL |
| soak·link | `soak-link.ps1` | as the `link` stage | as the `link` stage |
| soak·two-machine | an attached report | an anchored `RESULT=PASS` line, or a JSON `result`/`verdict` PASS | PASS; anything else SKIPPED (a sentence that merely mentions the token does not pass) |
| summary | the stage statuses | any FAIL / any WARN / any SKIPPED or `-SkipGpuCheck` / all PASS | FAIL / FAIL / INCOMPLETE / PASS; a mid-run tree or binary change forces FAIL |

Two refusals this contract makes explicit:

- **A `RESULT=` line can only downgrade a pass.** A probe that exits 0 while printing
  `RESULT=FAIL` is FAIL. The old `"(setup)"` substring test could turn a real `FAIL` into a gap; it is
  gone. Only an exit code that maps to SKIPPED can be a gap when the result says FAIL.
- **The worst row wins inside a stage.** A stage that adds a SKIPPED row after a failed one recomputes
  its status from the rows (`Status-Worst`), so a later "could not build" never masks an earlier FAIL.

The mapping functions are `Get-ProbeVerdict`, `Get-SoakAppVerdict`, `Get-SoakLinkVerdict`,
`Test-TwoMachineReport` and `Get-OverallResult` in `tools/evidence.ps1`; each takes the tool's exit
code and report and returns a status. They were exercised against synthetic tools in a throwaway repo
(exit 0 + `RESULT=FAIL`, `RESULT=FAIL (setup)` at exit 2, a FAIL report with exit 3, a missing report
with exit 0, an empty budget run, a prose-only two-machine file), not only read.

## 8. Windowless launches

Every process these stages start must be a console program with **no console window**, and so must
anything that program starts. `Start-Process` with redirected stdio gives a console program a console
of its own, and without a window style that console is visible. Four launchers were measured on this
box (a console-less parent, a console child; visible top-level windows counted, `MainWindowHandle`
read from the child):

| launch | child `MainWindowHandle` | new visible windows |
|---|---|---|
| `Start-Process ... -RedirectStandard*` (no `-WindowStyle`) | non-zero | **1** — the incident |
| `Start-Process ... -WindowStyle Hidden -RedirectStandard*` | 0 | 0 (nothing visible) |
| `cmd /d /s /c "... > out 2> err"` under `CreateNoWindow` | non-zero (a hidden console exists) | 0 |
| `ProcessStartInfo` + `CreateNoWindow`, async stdio | 0 | 0 (no console at all) |

The harness uses the last one, because it is the only form where there is nothing to show and nothing
for a descendant to inherit. It is the pattern `encode-probe.ps1` already used, now shared by
`evidence.ps1` (`Start-HiddenChild`) and `link-pair.ps1`.

**The limit of this layer.** `CreateNoWindow` gives *that child* no console. It cannot control what the
child does next: a tool that starts its own children with `Start-Process` plus redirection chooses its
own creation flags, and each such child gets a console of its own — and without `-WindowStyle Hidden`
that console is visible. That is exactly the incident's shape (a hidden `pwsh` running a script whose
`Start-Process` calls had no window style). So the fix belongs in the launcher that makes the decision,
not in a workaround from above.

| site | launch | state |
|---|---|---|
| `tools/evidence.ps1` `Invoke-Native` | `cargo` (gate/build), `git` | **fixed**: was `& $Command @Arguments` (the console child was not hidden); now `Start-HiddenChild` |
| `tools/evidence.ps1` `Invoke-NativeTimed` | `pwsh tools\soak-link.ps1` (link, soak) | **fixed**: was `Start-Process -WindowStyle Hidden`; now `Start-HiddenChild` + `Kill(true)` on the budget |
| `tools/evidence.ps1` `Invoke-ProbeProcess` | the four probes | **fixed**: same replacement; screenshot capture unchanged |
| `tools/evidence.ps1` `Get-GitState` | `git rev-parse`/`status` | **fixed**: through `Invoke-Native` |
| `tools/link-pair.ps1` `Start-SoakProcess` | `link_soak` (sender/receiver) | **fixed**: was `Start-Process -WindowStyle Hidden`; now `CreateNoWindow` + async stdio, flushed by `Save-ChildOutput` when the child is reaped or killed |
| `tools/soak-app.ps1` `Start-StreamListener` | ffmpeg listener | **fixed**: `-WindowStyle Hidden` (measured: handle 0, 0 new visible windows; ffmpeg is a leaf) |
| `tools/soak-app.ps1` the app launch (splat at ~3168) | `ferrous_qt.exe` / `ferrous.exe` | unchanged on purpose: the app under test is the one window a soak is allowed to show |
| `tools/soak-link.ps1` `Start-Child` (502-506) | `link_soak` ×2 | **blocked on its owner**: `Start-Process -FilePath $FilePath -ArgumentList $argumentLine -PassThru -WorkingDirectory $RepoRoot -RedirectStandardOutput $OutPath -RedirectStandardError $ErrPath` — no window flag at all. This is the incident's two consoles |
| `tools/link-idle-check.ps1` `Start-Child` (287-291) | `link_soak` | **blocked on its owner**: same shape |
| `tools/link-idle-check.ps1` the soak launch (804-805) | `pwsh -File soak-app` | **blocked on its owner**: same shape |

Until the two owner files are fixed, a `link` or `soak` run that would actually start soak-link is
**refused** (SKIPPED with that sentence), because the wrapper hides soak-link's own process and
soak-link would put two `link_soak` consoles on the desktop. The rest of the wrapper has no such hole
(the audit above is the complete list of launch sites); the stage's SKIPPED paths were run and are
safe.

### The fix for `tools/soak-link.ps1` (owner: link soak)

Replace `Start-Child` with the no-console launch and flush the pumped stdio where the child is reaped.
The patch was applied to a copy of the script and its pass and fail paths were run with the window
counter on (see the evidence below), so this is the exact form that was measured:

```powershell
function Start-Child([string]$FilePath, [string[]]$Arguments, [string]$OutPath, [string]$ErrPath) {
    $psi = New-Object System.Diagnostics.ProcessStartInfo
    $psi.FileName = $FilePath
    $psi.UseShellExecute = $false
    $psi.CreateNoWindow = $true
    $psi.WorkingDirectory = $RepoRoot
    $psi.RedirectStandardOutput = $true
    $psi.RedirectStandardError = $true
    foreach ($value in $Arguments) { [void]$psi.ArgumentList.Add([string]$value) }
    $p = New-Object System.Diagnostics.Process
    $p.StartInfo = $psi
    [void]$p.Start()
    $p | Add-Member -NotePropertyName OutTask -NotePropertyValue $p.StandardOutput.ReadToEndAsync() -Force
    $p | Add-Member -NotePropertyName ErrTask -NotePropertyValue $p.StandardError.ReadToEndAsync() -Force
    $p | Add-Member -NotePropertyName OutPath -NotePropertyValue $OutPath -Force
    $p | Add-Member -NotePropertyName ErrPath -NotePropertyValue $ErrPath -Force
    return $p
}

function Save-ChildOutput($Process) {
    if (-not $Process) { return }
    foreach ($pair in @(@('OutTask', 'OutPath'), @('ErrTask', 'ErrPath'))) {
        $task = $Process.PSObject.Properties[$pair[0]].Value
        $path = $Process.PSObject.Properties[$pair[1]].Value
        if (-not $task -or -not $path) { continue }
        if (-not $task.Wait(5000)) { continue }
        try { [IO.File]::WriteAllText($path, [string]$task.GetAwaiter().GetResult()) } catch { }
    }
}
```

and call `Save-ChildOutput` after each `WaitForExit` that reaps a child (`$script:Sender` at the forced
exit and at the final stop, `$script:Receiver` at the final stop, `$process` in the outer `finally`).
The stdio files keep the same names, so `report.txt`'s "check its .err.log" hints still point at them.
`link-idle-check.ps1` needs the same change at its own two sites.

### What was measured

Method: enumerate visible top-level windows (`EnumWindows` + `IsWindowVisible`, title non-empty) and
record the count and the set before and after each run; for the child itself read
`Process.MainWindowHandle`; after the run list `link_soak` PIDs that were not there before.

| run | result | wall | visible windows | new windows | leftover `link_soak` |
|---|---|---|---|---|---|
| `link` stage, unpatched `soak-link.ps1` | SKIPPED by the interlock | 0.0 s | 7 → 7 | 0 | 0 |
| `link` stage, missing exe (before the interlock) | SKIPPED | 0.9 s | 7 → 7 | 0 | 0 |
| `soak-link.ps1` (patched copy), 1 min, jpeg85 | PASS (exit 0) | 65.2 s | 7 → 7 | 0 | 0 |
| `soak-link.ps1` (patched copy), 2 min, 500 kbps throttle | FAIL (exit 5) | 124.2 s | 7 → 7 | 0 | 0 |
| verdict-contract run (12 stub cases) | exit 0, expected rows | ~2 min | 7 → 7 | 0 | 0 |

The stage also enforces the rule instead of just documenting it: `Get-SoakLinkWindowRisk` reads
`soak-link.ps1`'s `Start-Child` and, when it launches with `Start-Process` and neither `CreateNoWindow`
nor `-WindowStyle Hidden`, the stage is **SKIPPED** with that sentence before any build or launch (the
`link` stage and the `soak` stage's link row both call it). A skip is the right verdict: the check
could not run safely, so it must never be PASS.

The fail run's own gates produced the FAIL: picture hand-off latency, picture latency (scheduled), no
unexpected disconnect, audio reached the sink, audio buffer, quality recovery, write stall, audio
samples cut, receiver end state. `Get-SoakLinkVerdict` was then called on both report files (and on
report-PASS-but-exit-1, budget-kill 124, and no-report-not-built): PASS→PASS, report FAIL→FAIL,
inconsistent→FAIL, 124→FAIL, not-built→SKIPPED.

The pass and fail rows were produced with the *patched copy*, not with the repo's script: the repo's
script is the blocker above. The gates are unchanged by the patch — it moves stdio from the OS
redirect to a pipe and adds no check, so the numbers above are the same gates the 10-minute soak runs.

### Stray children

A stage that launches a tool must not leave it behind. The link stage snapshots `link_soak` PIDs before
the run, kills any that appeared during it in a `finally` (a crash or a budget kill still cleans up),
and marks the row **FAIL** if it had to kill one — a leaked child is a harness failure even when every
gate passed. Every `Wait-HiddenChild`/soak wait has a bounded lifetime and calls `Kill(true)`, which
takes the whole child tree. The stdio read after that wait is bounded too (`Read-ChildStream`, 5 s): a
grandchild that inherited the pipe can hold it open after its parent exits, and an unbounded read would
hang the stage before the caller could sweep. `link-pair.ps1` kills its children in `Stop-OwnChildren`
and flushes their output first.

