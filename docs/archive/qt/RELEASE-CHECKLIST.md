# Release checklist — Ferrous Studio Qt beta (historical)

> **Historical record. Do not run this checklist.** The Qt shell was removed on 2026-12-09; every
> `ferrous_qt.exe`, `--verify`, `package-qt` and Qt-installer step below refers to a tree that only
> exists at tag `qt-dogfood-2026-12-08-b2`. The classic app ships through `tools/package-app.ps1`.

One ordered list for cutting a Qt beta (`ferrous_qt.exe`) from this repository. Every item has the
command, the pass line to read, the evidence to keep, and whether that evidence already exists. It
does not replace the binding documents it cites:

> **Status (2026-12-09): historical — the Qt shell is removed.** Frozen at
> `qt-dogfood-2026-12-08-b2` (`df857c8`) and removed on `cleanup/remove-qt` (`baabbad`); several
> documents linked below (`QT-*`, `BENCH-AUTOMATION.md`) are deleted there. Do not cut a Qt beta from
> this list. The classic app's release path is [`BETA-NOTES.md`](../BETA-NOTES.md) +
> [`PACKAGING.md`](../../PACKAGING.md) (`tools/package-app.ps1`).

- [BETA-RELEASE.md](../BETA-RELEASE.md) — process, beta scope (§1.1/§1.2), soft freeze (§1.3), signing
  decision (§4), go/no-go (§5.2).
- [VALIDATION.md](../../VALIDATION.md) — validation day, soak, accessibility.
- [KNOWN-ISSUES.md](KNOWN-ISSUES.md) — the tester-facing list.

Branch `ui/modern-shell`. The Qt shell is **not** the `dist` payload. Nothing in this list publishes,
tags or uploads anything, and no step writes `release/`, `dist/` or `dist-redist/`. Local self-signing
is the opt-in packaging step in `docs/SIGNING.md`; it is not distribution signing and it does not
remove SmartScreen.

## How to read the status tags

| Tag | Meaning |
|---|---|
| **PROVEN** | The named artifact exists in the tree for the named commit/build; the path is given. |
| **RECORDED** | A document states the result with a date/commit, but the log/artifact is not in the tree. Re-run on the frozen commit. |
| **PARTIAL** | An artifact exists, but it is not for the frozen commit, is a dev build where a packaged build is required, or covers only half the item. |
| **OWED** | No artifact exists. The item has not been done for this cut. |

A skip is never a pass. **PARTIAL** and **RECORDED** become **PROVEN** only by a fresh run whose log
is kept beside the release. Never copy a number from another build's log into this one.

## State of the tree this checklist was written against (2026-12-07)

| Fact | Value |
|---|---|
| Branch / HEAD | `ui/modern-shell` / `80d439b` (`2026-12-07 15:00:06 -0500`, *docs: record the cleaned workspace in the dogfood manifest*) |
| Working tree | **dirty** — see `git status --porcelain`. At the time of writing: `installer/payload.files.iss` (a generated guard comment) and a code lane still landing under `crates/ferrous-render` / `crates/ferrous-output`, plus this document's own edits until committed. |
| Last full `--verify` | `ui-qt\build\verify\verify-batch4.err.log` — `[verify] summary: kind=end \| smoke=false \| range=0..0 \| ticks=511 \| failures=0 \| seconds=643.2 \| RESULT=PASS`, 223 assertions, composition 176/226/186/182, a11y 140 stops / 0 unnamed. Run against the tree that became `c30bf9b` + `e104c9d` with the **build-tree** exe, not the packaged payload. |
| Last packaged payload | Dogfood pin `qt-dogfood-2026-12-08` (`80d439b`): `target\qt-package\FerrousStudio-Qt\` (390.3 MB) + `FerrousStudio-Qt-1.1.6-win64.zip` (168.6 MB, SHA-256 `4162740D…7983D1`), exe SHA-256 `2B0D0049…0A8ABF`, audit log `ui-qt\build\verify\package-batch2b.log`; `docs/archive/DOGFOOD-BUILD.md` and `D:\FerrousStudio-Pins\2026-12-08-dogfood\`. The 2026-12-07 pin (`f7effb6`, 165.5 MB, `B9B8A1EF…CFE7`) is kept beside it. |
| Setup in the tree | **`target\qt-package\FerrousStudio-Qt-1.1.6-Setup.exe`**, 124,273,163 bytes, SHA-256 `45A23CB3…2739B`, ISCC 6.7.4 `Successful compile` (43.3 s) against the 390.27 MB / 1,445-file payload; silent install / launch / uninstall exercised on this machine (elevated, so the vcam registered). Clean-VM and non-elevated runs are owed (`docs/QT-INSTALLER.md`). |
| Last packaged 30-min soak | 2026-12-04 artifact only (`docs/VALIDATION.md`, exe SHA-256 `FB7C6C95…`). The 2026-12-07 packaged attempt's wrapper exited early and the app kept recording for 25.7 min (`docs/archive/wip/ui-parity/HANDOFF.md`). Not a 30-minute gate. |

---

# Phase 0 — Freeze

## 0.1 Freeze at a commit, not a folder

```powershell
git status --porcelain
git rev-parse --abbrev-ref HEAD
git rev-parse HEAD
git log -1 --format='%H %ci %s'
git tag --points-at HEAD
```

- **Pass:** `git status --porcelain` prints nothing; branch is `ui/modern-shell`; `git tag --points-at
  HEAD` prints nothing. Record the full SHA and timestamp in the sign-off block (Phase 10).
- **Evidence:** the terminal output, committed with the release note or kept beside the artifacts.
- **Status: OWED** — the tree is dirty (0.2). A release candidate built from a dirty tree cannot be
  reproduced or rolled back (`BETA-RELEASE.md` §2, §5.1).

## 0.2 Decide the in-flight batch before freezing

The performance batch is **committed** on top of `bf54d86` (in order): `e3b36fb` (render A3/A2),
`fda2306` (Link C1-C5), `52d29d6` (Qt teardown detach/join + parked-preview doc), `3ca2e4d` (results
and review docs), `93b5e27` + `9a2af5c` (stream_probe + loopback proof), `339bfbd` (release docs and
licences) and `227d0ee` (bench tools and `bench-all`). Its gates: full `--verify` 505 ticks /
0 failures / 634.8 s (185 assertions, `verify-perf2.err.log`), `pipeline-budget` PASS in 6 scenes
(281.1 s), a 2-minute Link soak PASS, and the render matrix in
`docs/archive/wip/perf/RESULTS-PERF-BATCH.md`.

The **second batch** is also committed, on top of `227d0ee`: `7fb1193` + `417039b` (bench/ingest docs,
C3 preview corners), `51a4c73` (loudness verdict/target/peaks), `f8f6289` (status-bar stream health
row), `53a2aea` + `098726c` (Link C4/C5 checker and evidence), `aa78aa9` (bench-all QtBinDir/nullable
vertical), `f7effb6` + `9b7133a` + `555521c` + `9db621e` (dogfood guide, package, pin, durable copy),
`9b9a727` (clippy), `1016299` (studio A1 + B4 preview memo), `92b7ace` (loudness cases 452-455 and the
Link-report fix), `8da3ff6` (limiter description formatting), `2aecc5a` (filters A/B design),
`ebdf445` (multiview design + tile contract), `c30bf9b` (preview C1/C2 + the device-loss fix), `e104c9d` (platform shell: tray, report a
problem, drop, clipboard) and `80d439b` (dogfood manifest). Its gate: full `--verify` **511 ticks /
0 failures / 643.2 s, 223 assertions, RESULT=PASS** (`ui-qt\build\verify\verify-batch4.err.log`), on
the build-tree exe.

The **finish batch** is the post-beta feature lanes L1–L14 (`docs/archive/wip/ui-parity/FINISH-QUEUE.md`):
Studio Mode, projector output (programme, source, concurrent consumers), the transitions GPU mix,
direct canvas editing on both canvases, soundboard playback, the OBS plugin UI, the accessibility/DPI
pass, Stats ENCODE, the master monitor/limiter, the GitHub update check, the snapshot/vertical PVW and
the read-only pipeline audits. Committed lanes name their commits in their docs (`10c2ca2` Studio Mode
and projectors, `1661e7a` transitions GPU mix); the lane record's own gate is **677 ticks / 0
failures / 850.4 s**, a11y 140 stops / 0 unnamed, 0 contrast failures, `pipeline-budget` PASS. Before
the freeze, record the commit that contains each lane — the worktree still carries uncommitted
`ui-qt/` and `crates/` changes — and keep the post-beta ones out of the gates per §0.5 and
`BETA-SCOPE.md`.

The preview C1/C2 experiment **is** part of the second batch (`c30bf9b`); the earlier attempts are
kept with their measurements in `docs/archive/wip/perf/PREVIEW-CADENCE-ATTEMPT.md` and must not be
resurrected from those notes.

Before the freeze, `git status --porcelain` must still print nothing. If any of these commits is
reverted or amended, re-run Phases 1-3. Do not ship a half-committed tree (`BETA-RELEASE.md` section
8.5).


## 0.3 Prove the frozen commit produced the artifacts

After packaging and installing, re-run `git status --porcelain` (must still be empty) and compare
`git rev-parse HEAD` with the commit recorded in the launch summary, the soak report and the sign-off.
`target/` is git-ignored, so a clean tree after packaging is expected.

## 0.4 Freeze rule after the RC

Only a blocker fix (with its own commit and a re-run of Phases 1–5), documentation that is wrong about
the build, the version string and the hashes may change (`BETA-RELEASE.md` §5.1). No dependency bumps,
no Qt/KDDW/WebView2 changes, no refactors, no new panels. Every artifact is rebuilt and re-hashed; a
previously built zip is never "the same" after a rebuild.

**Never:** push a `v*` tag (it publishes the egui release), add a signing step, upload anything, or
edit/replace a previous build's artifacts in place.

## 0.5 Scope freeze — the post-beta features must not gate

`docs/archive/BETA-SCOPE.md` is the scope authority for this cut. Read it before freezing and reconcile the
release note against it (§9.1–9.3).

The owner's 2026-12-04 note (`BETA-RELEASE.md` §1.2) puts **projector output targets, the transitions
GPU mix pass, scene groups, and Studio Mode's render half** outside the beta. They must not gate the
release: no phase below may be marked red because one of them is incomplete, unmeasured or excluded,
and none belongs in the sign-off list. If one is present in the build, `BETA-SCOPE.md` records its
state; if it is absent, nothing in the note may promise it.

- **Do not block** on the per-scene/multiview-grid projector targets, the transitions GPU mix, scene
  groups or the studio render half. "Not in this cut" is the answer, not a delay.
- **Do not claim** a post-beta feature in the release note unless `BETA-SCOPE.md` marks it implemented
  and the packaged build was re-verified with it (Phase 2.1/6.2). The scope label is the owner's; the
  note follows the label.
- **Do not reclassify** a GPU-busier feature here. The transitions GPU mix is listed as *rejected* in
  `GPU-BUDGET.md` P1-7; an owner decision (with the measured before/after) is required before it can
  be described or gated.
- **Mechanics are in [`RELEASE-MECHANICS.md`](RELEASE-MECHANICS.md):** the GPL source offer and what
  must be published (§1), what may not be redistributed (§2), the upload set/order and GitHub release
  fields (§3), and the egui-retirement preconditions (§4). Phases 4/7/8 check the result; this
  section only freezes scope.

- **Status: OWED** - the label on Studio Mode, the projector windows and the GPU mix is stale versus
  the tree, and the note depends on the owner lifting or keeping it (`BETA-SCOPE.md`, "Owner decisions
  this reconciliation needs").

**Freeze evidence bundle:** run `pwsh -File tools/acceptance.ps1 -Mode Full` on the frozen commit and
keep the bundle; see [`wip/perf/ACCEPTANCE.md`](../wip/perf/ACCEPTANCE.md). It records the commit, the
stage logs, the artifact hashes, the full-verify / pipeline-budget / soak gates, and it keeps the
two-machine and clean-VM items marked OWED rather than PASS.


---

# Phase 1 — Source gates

Run from the repository root on the machine that will produce the artifacts, after 0.1. Each of these
must be re-run for the frozen commit even if it passed earlier.

## 1.1 Workspace tests

```powershell
pwsh -File tools/test-workspace.ps1
```

- **Pass:** exit 0; `%TEMP%\ferrous-workspace-sweep\summary.csv` shows 0 failed and 0 `TIMEOUT`. It
  runs the same tests as `cargo test --workspace`, one package at a time.
- **Evidence:** `%TEMP%\ferrous-workspace-sweep\summary.csv` + the per-package logs.
- **Status: PARTIAL** — the last full sweep (`docs/VALIDATION.md`) is 2026-12-04 at `1daf3a8`:
  1,471 passed / 0 failed / 28 ignored / 20.0 min / 49 packages. That predates `bf54d86` and every
  lane since. **OWED** for the frozen commit.

`cargo test --workspace` is the normal command and is allowed; the script exists because one workspace
invocation is silent for ~20 minutes and a hung test otherwise kills the run without naming the package.

## 1.2 Lints

```powershell
cargo clippy --workspace --all-targets -- -D warnings
```

- **Pass:** exit 0, zero warnings.
- **Evidence:** terminal log.
- **Status: OWED.**

## 1.3 Formatting

```powershell
cargo fmt --all -- --check
```

- **Pass:** exit 0.
- **Evidence:** terminal log.
- **Status: OWED.**

## 1.4 The FFI header matches its sources

The C header is generated and checked in; a hand-edited header is a lie the Qt build cannot detect.

```powershell
Push-Location crates\ferrous-ffi
cbindgen --config cbindgen.toml --crate ferrous-ffi --output include\ferrous.h
Pop-Location
git diff --exit-code -- crates/ferrous-ffi/include/ferrous.h
```

- **Pass:** regeneration changes nothing (`git diff --exit-code` exits 0). The soundboard ABI
  (`FerrousSoundPad`, `ferrous_soundboard_*`) is present in the checked-in header at the time of writing.
- **Evidence:** the empty diff.
- **Status: OWED** for the frozen commit (regenerating now would also rewrite an unrelated header if the
  in-flight crate changes touch the ABI).

---

# Phase 2 — Engine and performance evidence

## 2.1 The full scripted evidence run (`--verify`)

Run the **packaged** shell, not `ui-qt\build\ferrous_qt.exe`, for release evidence. Only one
`ferrous_qt.exe` may run at a time (single-instance lock + one global hotkey). `--verify-dir` puts the
profile store, layout and engine log under that folder, so the operator's profile is never read or
written.

```powershell
$env:QT_ASSUME_STDERR_HAS_CONSOLE = "1"   # a GUI-subsystem exe logs nowhere capturable without this
target\qt-package\FerrousStudio-Qt\ferrous_qt.exe --verify --verify-dir target\qt-package\verify\shell 2>&1 |
  Tee-Object target\qt-package\verify\verify-final.err.log
target\qt-package\FerrousStudio-Qt\ferrous_qt.exe --verify-restore --verify-dir target\qt-package\verify\shell
```

- **Pass — record the summary line verbatim.** It has the shape:

  ```text
  [verify] summary: kind=end | smoke=false | range=0..0 | ticks=<n> | failures=0 | seconds=<s> | RESULT=PASS
  ```

  Also require `[verify] verify done` (both phases) in the log, at least ten screenshots written, and
  `--verify-restore` logging `[verify-restore] status: restored layout` and `[verify-restore] open:`.
- **What to record:** ticks, failures, seconds, `RESULT=PASS`, the screenshot count, the composition
  sizes (`176 / 226 / 186 / 182` is the mockup default, `HANDOFF.md`), and the a11y lines (last
  measured: 140 focus stops, 0 unnamed, 87 contrast pairs × 3 themes, 0 below 4.5).
- **Exit code:** `finishVerify` ends the run with `Qt.exit(failures > 0 ? 1 : 0)`
  (`ui-qt/VerifyHarness.qml`), so the full run exits 0 only on `failures=0`; a watchdog abort also exits
  1. `docs/QT-CI.md` records the same contract.
- **Evidence:** `target\qt-package\verify\shell\*.png`, the log, the saved layout fixture.
- **Status: PARTIAL** — `ui-qt\build\verify\verify-batch4.err.log` is a full PASS
  (`ticks=511 failures=0 seconds=643.2`, 223 assertions, a11y 140 stops / 0 unnamed) against the tree
  that became `c30bf9b` + `e104c9d`, including the preview C1/C2, stream-health, loudness, platform
  shell and GPU-reset blocks — but with the **build-tree exe**, not the packaged payload. Run it again
  after the freeze and keep that log.

## 2.2 `bench-all` — Quick, Full, Soak

```powershell
# The gate tier: render matrix + pipeline-budget + preview ratio
pwsh -File tools/bench-all.ps1 -Mode Quick

# Adds vertical-cost, gpu-encode-budget and a 2-minute Link soak
pwsh -File tools/bench-all.ps1 -Mode Full

# Full + the 30-minute A/V recording (this is the release soak)
pwsh -File tools/bench-all.ps1 -Mode Soak
```

- **Pass:** exit 0 and a last line of the shape
  `[bench] result=PASS phases=render_bench=PASS,pipeline_budget=PASS,preview=PASS out=<OutDir>\run-<utcstamp>-<gitsha>.json`.
  Exit 1 = a gate threshold failed; 2 = config/binary error; 3 = INVALID (busy host, no valid
  measurement). **INVALID is not PASS.**
- **Baseline policy (binding, `BENCH-AUTOMATION.md`):**
  - The baseline is machine-specific (GPU, driver, OS build, theme, window size). A key mismatch prints
    `not comparable:` and marks baseline-relative checks as not run; it does **not** fail. Do not use
    `-AllowMachineChange` to make a comparison exist.
  - No baseline = measure and report only; absolute gates still run. Record that, do not call it a pass
    for the relative rows.
  - `-UpdateBaseline` re-records the baseline and is a **product decision**. It must be justified by a
    before/after table (`GPU-BUDGET.md` §3/§6), never used to make a regression disappear.
  - `pipeline-budget` keeps its own baseline (`tools/pipeline-budget-baseline.json`) and its own
    comparison logic; `bench-all` re-runs it rather than duplicating the rules.
- **Evidence:** `<OutDir>\run-*.json` (authoritative), `run-*.md`, `logs\<stamp>\`.
- **Release rule:** a release run must **not** use `-Pending`; assert the run JSON has `pending: []`
  (and `params.pending: []`). A pended phase runs but withholds its gate, so it is evidence, not a pass.
- **Status: RECORDED (dev run, not a release run)** — `bench-all -Mode Quick -Pending preview
  -UpdateBaseline` on `227d0ee` produced `ui-qt\build\bench\run-20261207-165035Z-227d0ee3cf45.json`
  (and `.md`): render_bench PASS (7 scenes), pipeline_budget PASS (six scenes, 276 s), preview
  PENDING at 125-126 compositor fps vs a 60 fps ring. The baseline was created by that run
  (`ui-qt\build\bench\baseline.json`). Because `-Pending preview` was used, **this is not a release
  run**: a release run must omit `-Pending` and its JSON must show `pending: []`. Two defects fixed
  after that run change what a fresh run means: the formatter bug that printed a digit in 23 fields
  (including the Link audio line) and the Link phase accepting any `report.json` it found
  (`92b7ace`) — so the recorded run's Link line is **not** quotable and the preview row must be
  re-measured on the C1/C2 build, whose present ratio changed (`35-37` window fps at a 30 fps ring).

Notes on flags: `bench-all` has no `-Seconds`; its duration flags are `-MeasureSec` (per scene),
`-LinkMinutes` (default 2) and `-AvMinutes` (default 30). `render_bench` has `--warmup <sec>` now (the
harness passes it); `-Pending <phase>` is only for development and is forbidden in a release run.

## 2.3 Pipeline budget on its own

```powershell
pwsh -File tools/pipeline-budget.ps1
```

- **Pass:** exit 0; every one of the six scenes (`light, heavy, 4k, static, filters, encode`) measured;
  exit 2 is a regression. `-DryRun` validates configuration without touching the GPU.
- **Evidence:** terminal log, optional `-Csv` rows.
- **Status: RECORDED** — `docs/archive/wip/perf/RESULTS-PERF-BATCH.md` records *PASS: no regressions in 6
  scene(s); ran in 281.1 s* on the pre-C1/C2 tree, `docs/archive/DOGFOOD-BUILD.md` records a PASS on the
  pinned `f7effb6` tree, and `docs/archive/REBUILD-PROGRESS.md` records the 2026-12-04 baseline at `e01a384`,
  but no current log file exists in the tree. Re-run on the frozen commit and keep the log.

## 2.4 GPU attribution for the new modes

`gpu-probe.ps1` is interactive by design and is deliberately not automated
(`BENCH-AUTOMATION.md`). It is the required evidence for the modes this tree added:

```powershell
pwsh -File tools/gpu-probe.ps1 -Launch          # launches and marks phases with I/H/D/C/O/M/Q
pwsh -File tools/gpu-probe.ps1 -ProcessId <pid> -ConfigDir <config> -MaxSeconds 600
```

- **Required series:**
  - Studio Mode **off** (must be counter-identical to the pre-studio baseline) vs **on** with the pane
    visible. Expected from `docs/archive/wip/ui-parity/STUDIO-MODE.md`: `compose_passes` 1.00 → 1.50,
    `layer_draws` 3.00 → 4.50, 0 extra read-backs/copies, +25.3 MB VRAM, 3D 11.1 % → 17.5 % at 30 fps.
  - Projector: `projector-idle` / `-open` / `-paused` / `-closed`. One open program projector must show
    0 extra compose passes and 0 extra copies/read-backs; closed must return to `projector-idle`
    (`docs/archive/wip/ui-parity/PROJECTOR-OUTPUT.md` §5).
  - Transition frames: the GPU unit test pins `compose_passes` 3.00/frame against 2.00 before and
    `readbacks` 1.00/frame; the four-state live series is still owed
    (`docs/archive/wip/ui-parity/TRANSITIONS-GPU.md` §5; `GPU-BUDGET.md` classifies the pass as needs-proof).
  - Preview corners (C3/U14): offscreen layer + mask removed, `gpu-probe` preview phase before/after
    owed (`GPU-BUDGET.md` §2 U14, `STARTUP-UI-BUDGET.md` U14).
  - Multiview (if a tier ships): dock open/closed/minimised/covered series, `pipeline-budget` PASS and
    `compose passes/frame +0.0` for a tile pass (`docs/archive/wip/perf/MULTIVIEW-DESIGN.md` §5.3).
- **Studio is partly measured, but not by this probe.** The A1/B4 row is an engine measurement:
  `render_bench 10 gpu studio` went from read-backs 2.00 (bgra 1.00) to 1.00 (bgra 0.00) and work
  mean 5.7-6.0 to 3.03 ms (`1016299`, `RESULTS-PERF-BATCH.md`). That is not the four-state app-level
  `gpu-probe` series this item asks for, so it stays owed.
- **Evidence:** the CSVs in `%TEMP%` and the four-state notes.
- **Status: OWED.** No `gpu-probe` CSV for studio/transition/projector/corner exists in the tree.

## 2.5 Link soak

`bench-all -Mode Full` runs a 2-minute Link soak; `-Mode Soak` keeps that and adds the A/V soak. The
30-minute Link run is a separate release soak.

```powershell
cargo build --release -p ferrous-link --example link_soak   # only if the example binary is missing
pwsh -File tools/soak-link.ps1 -Minutes 30
```

- **Pass:** `RESULT=PASS`; hand-off p95 ≤ 250 ms and max ≤ 500 ms (the tool's gate; `AUDIT-LINK`'s
  60/120 ms investigate line is advisory). Receiver memory needs ≥ 2 minutes of samples or it reports
  `UNMEASURED` — that is not a pass for that row.
- **Evidence:** `report.txt` (and `<stamp>` JSONL if `-Keep`).
- **Status: PARTIAL** — `ui-qt\build\verify\soak-link.out.log` (2026-12-07) is a 2-minute
  `RESULT=PASS`: p50 24 ms / p95 30 ms / max 31 ms, 0 unexpected disconnects, audio 0.96× nominal,
  receiver memory `UNMEASURED`. The corrected 2-minute run reports p50 29 / p95 50 / max 50 ms and
  audio 0.999× (`RESULTS-PERF-BATCH.md`). C4/C5 now have their own checker evidence (idle PASS;
  stale-job drop PASS at 4K120 under load, p95 195 / max 274 ms, 327 frames skipped by the newest-wins
  path — `docs/archive/wip/perf/RESULTS-PERF-BATCH.md` §"Ferrous Link — C4/C5 evidence"), but that is a
  single-host loopback with deliberate CPU starvation, not two PCs. The 30-minute run is **OWED**.

## 2.6 Live ingest: `stream_probe` against a local listener, then a real service key

This is the only evidence in the repository that a stream reaches a **receiver** with a real
RTMP/RTMPS/SRT handshake (`docs/archive/wip/perf/STREAM-PROBE.md`). The e2e tests push FLV/MPEG-TS at raw
`tcp://`/`udp://` and prove muxing/reconnect, not ingest.

Prerequisites: an `ffmpeg.exe` beside the example binary (`target\release\examples\`) or on `PATH`; a
free port; only one capture session on the PC (the probe takes no instance lock but opens real audio
devices unless `--no-audio`); a release profile (a debug compositor is not the shipping path).

**Terminal 1 — local RTMP listener writing what it receives:**

```bat
ffmpeg -listen 1 -i rtmp://127.0.0.1:1935/live/test -c copy out.flv
```

**Terminal 2 — the probe:**

```powershell
cargo run --release -p ferrous-engine --example stream_probe -- `
  --url rtmp://127.0.0.1:1935/live/test --seconds 15
```

- **Pass:** exit 0 and a `STREAM-PROBE: PASS (…)` line, with `started=true`, `stop_result=ok`,
  `reconnects=0`, `kbps` > 0, and `frames` near `seconds × fps` (450 for 15 s at 30 fps). `kbps=0`
  while frames were written means the receiver never accepted enough to mux (exit 8).
- **Proof at the receiver** (the actual ingest evidence), after the listener finalises `out.flv`:

  ```bat
  ffprobe -v error -show_entries format=format_name,duration:stream=codec_name,codec_type,width,height,avg_frame_rate -of default=nw=1 out.flv
  ```

  Pass: `format_name=flv`; `h264` video (or `hevc` if `--encoder hevc_nvenc` was accepted) at the
  requested size/rate; `aac` audio; duration ≈ the requested window. `ffprobe` is **not** in the
  payload — use the one on `PATH`/`dist\`.
- **Measured 2026-12-07 (loopback, PROVEN):** `started=true`, `first_frame_ms=83`,
  `seconds_streamed=10.010`, 295 frames, `stop_result=ok`, `reconnects=0`; the listener exited 0 and
  wrote a **7,446,738-byte FLV**, ffprobe `h264 1280x720 @ 30/1` + `aac`, duration **10.136 s**.
  This proves the handshake, FLV mux, H.264 encode and the start/stop/flush path. The real-service-key
  row below is still OWED (it is the only test of the service's own auth/ingest rules).
- **Real service key** (the only way to test the service's own ingest): use a throwaway/unlisted key,
  never a production one. The last path segment is the key and is printed masked:

  ```powershell
  cargo run --release -p ferrous-engine --example stream_probe -- `
    --url rtmps://live.example.com/app/live_123456_abcdef --seconds 30 --out-json stream-proof.json
  ```

  Keep `stream-proof.json` (parent directory must exist) and a screenshot/manual note of the service
  dashboard accepting the stream. The probe cannot report the service's own verdict.
- **What this does not prove:** DNS/NAT/firewalls, TLS certificates, service authentication, the
  service's bitrate/codec/keyframe rules, reconnection tolerance, real-network latency, or delivery
  under back-pressure (the loopback listener accepts immediately). Say so; do not upgrade the result to
  "streaming works on the internet".
- **Status: OWED.** The example and its document are **untracked** at `bf54d86`; no `stream-proof.json`
  exists in the tree. Commit the example/doc before freezing.

---

# Phase 3 — Package

## 3.1 Build every staged FFI DLL in one invocation

`installer/payload.manifest.json` lists **15** FFI DLLs; `package-qt.ps1` fails by name if one is
missing. (`docs/QT-CI.md` lists the same fifteen; the manifest remains the authority.)

```powershell
cargo build --release --locked `
  -p ferrous-ffi -p ferrous-tiktok-ffi -p ferrous-vst3-ffi `
  -p ferrous-autotune-ffi -p ferrous-config-ffi -p ferrous-obsimport-ffi `
  -p ferrous-preflight-ffi -p ferrous-diagnostics-ffi `
  -p ferrous-filters-ffi -p ferrous-multiview-ffi `
  -p ferrous-migrate-ffi -p ferrous-vertical-ffi `
  -p ferrous-hotkeys-ffi -p ferrous-remote-ffi -p ferrous-remote-dispatch-ffi
```

- **Pass:** all 15 DLLs newer than the sources in `target\release`; `ferrous_vcam.dll` and
  `ferrous-obs-host.exe` staged on demand.
- **Status: OWED** for the frozen commit (some of the in-flight Rust changes are in these crates).

## 3.2 Payload list parity

```powershell
pwsh -NoProfile -File tools/check-payload-parity.ps1
```

- **Pass:** exit 0; summary reads `manifest : 54 files, 16 FFI DLLs, 14 licences` and
  `derived : installer guard current, cmake 16/16, ci crates 16/16`.
- **Fail means drift:** fix the generated guard with `pwsh -File tools/update-payload-files.ps1`, or the
  manifest/CMake/CI list. Never add a broad allowed-DLL rule to silence it.
- **Status: OWED.**

## 3.3 Stage the payload and zip it

```powershell
pwsh -File tools/package-qt.ps1
```

- **Pass:** staging summary printed; payload audit passes (manifest complete, no undeclared DLL,
  imports resolved, licences present); staged `ffmpeg -version` matches the pin; the built-in 6 s launch
  passes; the zip is written under `target\qt-package\`.
- **`-SkipBuild`** reuses `ui-qt\build`; use it only when that build is from the frozen commit.
- The script refuses an output directory inside `dist/`, `dist-redist/` or `release/`. Leave
  `-OutputDir target\qt-package`.
- **Status: PARTIAL** — `ui-qt\build\verify\package-dogfood.log` (2026-12-07 12:47) records the
  payload audit passing and a staged launch from a clean profile that stayed alive for the dogfood
  pin: 383.6 MB staged folder, zip 165.5 MB, exe 14,922,752 bytes (`docs/archive/DOGFOOD-BUILD.md`). The
  earlier `package-after-canvas.log` (08:22) recorded 1443 files / 383.1 MB / 107 DLLs / 13 licences
  and a 165.3 MB zip. Neither is the frozen commit. (`BETA-RELEASE.md`'s 1439 / 377.5 MB / 105 DLLs /
  163.6 MB / 115.3 MB figures are from an older payload; quote a fresh packaging log.)

## 3.4 Payload audit on the staged folder (independent re-run)

```powershell
pwsh -File tools/check-payload.ps1 -PayloadDir target\qt-package\FerrousStudio-Qt
```

- **Pass:** the audit prints file count, total size, every DLL, `install : ferrous_vcam.dll -> regsvr32
  (installer, machine-wide)`, the licence count, and `payload check passed`. No `*.pdb/*.lib/*.exp/*.ilk`,
  no GPL-only Qt module, no undeclared DLL, no unresolved import.
- **Evidence:** the packaging log contains this summary; keep the log.
- **Status: PARTIAL** — 2026-12-07 payload only.

## 3.5 The bundled FFmpeg

```powershell
& target\qt-package\FerrousStudio-Qt\ffmpeg.exe -version | Select-Object -First 1
Get-FileHash target\qt-package\FerrousStudio-Qt\ffmpeg.exe -Algorithm SHA256
Test-Path target\qt-package\FerrousStudio-Qt\licenses\ffmpeg-LICENSE.txt
Test-Path target\qt-package\FerrousStudio-Qt\licenses\FFmpeg-SOURCE.txt
```

- **Pass:** the first line names the pinned build `N-129410-g7deb6639f9`; the SHA-256 is recorded;
  both licence/source files exist. The measured pinned exe hash is
  `2b2e9be5267f086cbf3922d2aba9e53c116515d915b4f9f0af395feadedf67de`; a mismatch means a different
  build got staged (the script also falls back to `dist\ffmpeg.exe` and then `PATH`, and warns on
  `PATH`). The CI `18fbb8bf…` value is the asset **zip**, not the exe.
- `ffprobe.exe` is not shipped and is not needed at runtime.
- **Status: PARTIAL** — packaged 2026-12-07; re-run on the frozen payload and record the exe hash.

---

# Phase 4 — Installer and clean-machine capture

## 4.1 Compile the installer from the final payload

```powershell
ISCC /DAppVersion=<version> installer/FerrousQt.iss
```

- **Pass:** `Successful compile`; the generated guard `installer/payload.files.iss` did not throw; output
  `target\qt-package\FerrousStudio-Qt-<version>-Setup.exe`.
- **Version rule:** `Cargo.toml` first, then the same `X.Y.Z` to `/DAppVersion`; the zip name and the
  Setup name must carry the same version. Omitting the define silently uses the hard-coded `1.1.6` in
  `installer/FerrousQt.iss`.
- **Status: PASS (compile) — 2026-12-07, ISCC 6.7.4** (`C:\Program Files (x86)\Inno Setup 6\ISCC.exe`,
  already present via winget; the earlier "not installed" note was wrong). `Successful compile`, 43.3 s,
  no warnings, `target\qt-package\FerrousStudio-Qt-1.1.6-Setup.exe` 124,273,163 bytes, SHA-256
  `45A23CB39498F28F1D86DE2C8A8729B41AD0E3439CBA6198F5D0658A7392739B`, against the 2026-12-08 payload
  (390.27 MB, 1,445 files, exe `2B0D0049…`). The generated guard `installer/payload.files.iss` was
  regenerated (stale `Qt6QuickEffects` note) and `tools/check-payload-parity.ps1` passes: 54 files,
  16 FFI DLLs, 14 licences (the install below ran on the 52-file payload, before the update verifier
  and the Ferrous source offer were added). Silently installed to a temp dir (1,446 files / 377.0 MB, shortcuts and
  the HKCU uninstall entry correct, no `vc_redist` because the runtime is present), launched from the
  install dir with a throwaway profile (496 frames, exit 0 through `--quit-after`), uninstalled
  silently with the directory, uninstall key, Start-menu group, desktop icon and the vcam CLSID all
  removed. The console was elevated, so the vcam registered rather than skipping — the non-elevated
  path, `/ALLUSERS`, and the clean VM are the remaining evidence (`docs/QT-INSTALLER.md`).
- The clean-machine checks below (4.2-4.4) are still the release evidence; this row only proves the
  compile and the install/uninstall mechanics on the build machine.

## 4.2 Clean VM / Windows Sandbox install (per user by default)

Run on a clean Windows 10/11 VM or Sandbox, not on the build machine.

```powershell
Start-Process .\target\qt-package\FerrousStudio-Qt-<version>-Setup.exe
# or the silent per-user path:
# .\target\qt-package\FerrousStudio-Qt-<version>-Setup.exe /VERYSILENT /LOG="%TEMP%\ferrous-qt-install.log"
Get-ChildItem "$env:APPDATA\Microsoft\Windows\Start Menu\Programs\Ferrous Studio Qt Preview"
```

- **Pass, record with screenshots:**
  - installs to `%LOCALAPPDATA%\Programs\Ferrous Studio Qt Preview` with **no elevation**;
  - Start menu contains the app, **Third-Party Notices**, and the uninstaller; optional desktop icon;
  - Add/Remove shows `Ferrous Studio Qt Preview <version> (Preview Build)`;
  - launching from the installed shortcut starts the shell and shows the preview (Phase 5);
  - `/ALLUSERS` repeat installs to `Program Files`, elevates, and offers the VC++ runtime task.
- **Known clean-machine behaviours to record, not "fix" on the day:** VC++ 2015-2022 runtime missing
  (per-user keeps `redist\vc_redist.x64.exe` and says so); WebView2 runtime missing (Browser dock only,
  Ready-page note); the virtual-camera task raises one UAC prompt and is hidden on Windows 10.
- **Evidence:** installer log (`/LOG=`), screenshots of the wizard, Start menu, Add/Remove, installed
  folder, and the first launch.
- **Status: OWED.**

## 4.3 Running guards

With the shell open, run Setup and then the uninstaller: both must refuse with a message. Close the
shell; both proceed. The guard covers `ferrous_qt.exe`, `Ferrous Studio.exe` and a raw `ferrous.exe`.

- **Status: OWED.**

## 4.4 Uninstall and the recordings guarantee

Use the acceptance script in `QT-PACKAGING.md` §"Manual acceptance script" step by step (prepare a
sentinel recording folder, then the six uninstall choices, `/CLEAN=0`, `/CLEAN=1`, Cancel).

```powershell
$rec = 'D:\ferrous-uninstall-test\recordings'
New-Item -ItemType Directory -Force $rec | Out-Null
Set-Content (Join-Path $rec 'keep.mkv') 'sentinel'
# ... install, run, uninstall with each choice ...
Test-Path (Join-Path $rec 'keep.mkv')      # must be True in every case, including /CLEAN=1
```

- **Pass:** settings/sign-in/presets kept unless ticked; caches/logs/temp removed only when ticked;
  `%APPDATA%\Ferrous Studio\settings.json` (classic) and `%APPDATA%\Ferrous\data` survive; **no
  recording, screenshot, sound or output folder is ever removed**; Cancel leaves the app installed;
  silent uninstall keeps data, `/CLEAN=1` removes only the enumerated paths.
- **Evidence:** terminal transcript per step, the `Test-Path` outputs, and a screenshot of the data
  dialog.
- **Status: OWED.**

## 4.5 Coexistence with the classic egui install

Install both shells, run both, uninstall each in turn; the other must still work. Record the
`%APPDATA%\Ferrous` caveat (uninstalling **egui** and removing its data deletes the Qt shell's data;
the reverse does not). The virtual camera is one machine-wide CLSID: installing the preview repoints it,
uninstalling the preview removes it, and the classic app's **Tools → Install Virtual Camera** restores
it.

- **Status: OWED.**

---

# Phase 5 — Launch preflight

Run against the installed (or staged) payload, not the dev build.

## 5.1 Media gate (FFmpeg pre-flight and Start refusal)

1. Launch the shell. **Pass:** no error banner naming FFmpeg; `View → Pre-flight checks…` shows a
   resolved `ffmpeg.exe` path and version and an encoder verdict. A WARN without NVENC still records
   (libx264).
2. Negative test: in `Settings → Advanced → FFmpeg path` point at a non-existent file and press Record.
   **Pass:** the action is refused **before** the card reaches `STARTING` (stays `IDLE`, `lastError` set,
   a banner with the reason and a Fix button). Restore autodetect afterwards.
3. **Evidence:** screenshots of both states, the engine log lines, and the packaged `ffmpeg.exe` hash
   from 3.5. **Status: RECORDED** — the Start gate landed in `2ff262c` and `--verify` drives the bad-path
   case (`docs/archive/REBUILD-PROGRESS.md`), but no log/screenshot for the frozen payload is in the tree.
   **OWED** for this cut.

## 5.2 Every FFI DLL and the KDDW runtime load from the staged folder

`package-qt.ps1` writes the module list; read it rather than trusting the folder listing:

```powershell
Get-Content target\qt-package\verify\launch-summary.txt
Select-String -Path target\qt-package\verify\launch-summary.txt -Pattern 'ferrous_[a-z0-9_]*ffi\.dll=' |
  Measure-Object
Select-String -Path target\qt-package\verify\launch-summary.txt -Pattern 'kddockwidgets-qt62\.dll='
```

- **Pass:** all **15** FFI DLL paths equal `<staged folder>\…`, `kddockwidgets-qt62.dll` is the staged
  copy, `WebView2Loader.dll` likewise, and `result=alive after 6 s`.
- **Status: PARTIAL** — `target\qt-package\verify\launch-summary.txt` (2026-12-07) lists all 15 staged
  DLLs and `result=alive after 6 s`, and the dogfood pin ran from the staged folder from a clean
  profile (`package-dogfood.log`), but none of it is the frozen payload.

## 5.3 The KDDockWidgets QML module resolves (no dev fallback)

The development exe contains a compile-time fallback to `D:/build/kddw`; a clean machine has none.

```powershell
Select-String -Path target\qt-package\verify\launch-stderr.log -Pattern `
  'KDDW import paths|com\.kdab\.dockwidgets|module .* is not installed|FerrousShell/Main'
Select-String -Path target\qt-package\verify\launch-summary.txt -Pattern 'kddw_qml_qmldir='
```

- **Pass on a clean machine:** no `module "com.kdab.dockwidgets" is not installed`, no
  `FerrousShell/Main` load failure, `kddw_qml_qmldir=` names the **staged** `com\kdab\dockwidgets\qmldir`,
  and `[shared-preview-stats] path=engine shared texture` appears (the preview is alive).
- **Status: PARTIAL/OWED** — on this machine the 2026-12-07 summary reads
  `kddw_qml_qmldir=compile-time fallback` and the log loads `D:/build/kddw/com/kdab/dockwidgets/qmldir`,
  which is the documented dev-build behaviour, **not** clean-machine proof. Capture the clean-VM launch.

## 5.4 First run, no crash, no orphan

Launch from the installed shortcut with a fresh profile; wait for the engine chip and the first shared
frame; close it. **Pass:** no crash dialog, no `native-crash.txt` / `crash-*.txt`, no
`ferrous-qt`/`ferrous_obs_host` orphan left behind, and the log has no `ERROR` line at startup.

- **Status: OWED** (the clean install in Phase 4 produces this evidence).

---

# Phase 6 — Validation day and the hardware matrix

One session at the PC, against the packaged build, with the exe SHA-256 recorded. Procedure:
`VALIDATION.md` §"Beta hardware validation day (Qt shell)". The blocks below are the pass lines.

## 6.1 Hardware report

```powershell
pwsh -File tools/hardware-report.ps1 -Exe target\qt-package\FerrousStudio-Qt\ferrous_qt.exe
```

- **Pass:** read `## 8. Verdict` and the `ATTENTION:` list. The script **exits 0 even when a check
  fails** — the verdict table is the gate, not the exit code.
- **Required rows:** `FFmpeg found`, `Log present`, `Packaged executable`, and `NVENC available` if the
  beta claims hardware encoding. **Allowed to fail (record the block it removes):** `HDR present`,
  `Mixed DPI`, `Refresh >= 144 Hz`.
- **Evidence:** `%TEMP%\hardware-report-<host>-<date>.md` / `.json`.
- **Status: OWED** — the only report in `%TEMP%` is `hardware-report-KELBOSGAMINGPC-20261203-234446.*`,
  which predates this tree.

## 6.2 The 30-minute A/V soak on the packaged build

```powershell
pwsh -File tools/soak-av.ps1 -Shell qt `
  -Exe target\qt-package\FerrousStudio-Qt\ferrous_qt.exe -Minutes 30
```

- **Pass:** `<output>.mkv.report.txt` shows container/video duration within 2 s of the measured window,
  `|video − audio| < 0.5 s`, missing frames < 0.1 %, `RESULT: PASS`, and host GPU quiet (no > 60 %
  stretch over 60 s).
- **Watch the wrapper:** on 2026-12-07 the script exited 1 after starting the recording while the app
  kept recording (`HANDOFF.md`). If the wrapper exits early, the file is not soak evidence even when
  `ffprobe` looks healthy — re-run. No `-Seconds` flag exists; `-Minutes` accepts fractions.
- The soak reads no profile, uses the shell's compiled defaults (1080p60, libx264, MKV, Videos folder
  unless `-Encoder` seeds otherwise), and only **records**; the stream half stays manual (6.4).
- **Evidence:** the `.report.txt`, the GPU CSV, and the exe SHA-256 in the report.
- **Status: PARTIAL/OWED** — a 30-minute **packaged** PASS exists for the 2026-12-04 artifact (exe
  SHA-256 `FB7C6C9511ACB5FCD70BC9CA3B8379D34855AEE79B8B426F1DFF846CC1EDCBE0`,
  `docs/VALIDATION.md`). The 2026-12-07 **dev** 2-minute run is a PASS (`ui-qt\build\verify\soak-av-qt.mkv.report.txt`:
  7353/7353 frames, A/V 0.081 s, 0 PTS gaps, exe SHA `66E6C4D5…`). A 30-minute run on the frozen
  packaged artifact is **OWED**.

## 6.3 Validation blocks 1–8

| Block | Command / action | Pass line | Evidence | Status |
|---|---|---|---|---|
| 1. Launch and idle (10 min) | `pwsh -File tools/gpu-probe.ps1 -Launch`; leave the preview on | startup marks inside `STARTUP-UI-BUDGET.md`; no `ERROR`; idle returns after the pointer stops | `%TEMP%` CSV, startup log | OWED |
| 2. Preview and layout (5 min) | move/resize/float/re-dock every dock, split/tab groups, switch scenes, open Browser and VST3 | preview near 60 fps; no stall > 100 ms; no lost preview after float/re-dock; zero QML warnings | screenshots, `launch-stderr.log` | OWED |
| 3. Stream + record in-game (10 min) | private ingest or local RTMP sink; record to disk; play borderless | 60 fps both outputs; one encoder group; zero encoder drops; recording plays end to end | Stats/Performance numbers, recording, soak report | OWED |
| 4. Capture paths | WGC window, WGC display, DXGI display, alt-tab a minimised game | recovery within 5 s, output keeps advancing, placeholder appears if not | per-path notes + `FERROUS_CAPTURE_STATS` log | OWED |
| 5. Display and DPI changes | SDR↔HDR toggle, 144→240 Hz, 150 % DPI, move between monitors | no crash or hang; preview recovers or the limit is recorded; HDR is a finding, not a regression | screenshots | OWED |
| 6. Sleep/wake and device loss | sleep 30 s mid-preview, unplug/replug display, disable/enable the GPU | no crash or hang; record exactly what happens (M2 recovery is expected to be a restart if it fails) | notes, log | OWED |
| 7. Plugin host kill (M1) | kill `ferrous-obs-host.exe` during record+stream | last frame holds ≤ 5 s; new host ≤ 5 s; outputs keep advancing; no orphan hosts | event log | OWED |
| 8. Soak (30 min) | 6.2 | report thresholds pass; stream half run manually | report, numbers | PARTIAL (dev 2 min only) |

**Note (M2 / device loss):** the tree now recovers a GPU device loss (F-11, `docs/KNOWN-ISSUES.md`),
so block 6's pass line is "no crash/hang; record the recovery or the fallback". The **forced-loss** path
is not a real TDR: `-DeviceLoss` is egui-only and debug-only (`VALIDATION.md` §"Soak through device
losses"), and `FERROUS_FORCE_DEVICE_LOSS` is not a driver timeout.

**Capture matrix is an egui tool.** `tools/capture-matrix.ps1` defaults to `target\release\ferrous.exe`
and measures the egui shell's pointer cost; it is not a Qt release gate. For the Qt shell, block 4 plus
`FERROUS_CAPTURE_STATS=1` and `gpu-probe` are the capture-path evidence.

## 6.4 The stream half of block 8 (manual)

Start the stream from the Sessions/Controls card to a **private** ingest, leave it and the recording
running for the window, stop both, and wait for both chips to reach `IDLE`. Record: destination host
(no key), fps, bitrate, encoder drops, reconnects, whether the recording finalises, and the service's
own dashboard verdict. Never put a stream key in a report, log, screenshot or diagnostics bundle.

- **Status: OWED.**

## 6.5 Accessibility and DPI owner run

`VALIDATION.md` §D lists the 12-step run on real hardware with NVDA. Automated evidence already exists
(see status); the screen-reader, high-contrast and mixed-DPI rows do not.

| Case | Evidence rule | Status |
|---|---|---|
| Focus chain, names, roles | `--verify` a11y block: last measured 140 stops / 0 unnamed | PARTIAL (measured tree; re-run on the frozen payload) |
| Contrast, three themes | 87 required pairs × 3 themes, 0 below 4.5:1 | PARTIAL (measured tree) |
| 125 % at 1366×768 (1092×614) | `343-a11y-125pct-1366x768.png`, dialogs fit | PARTIAL (capture, measured tree) |
| 150 % at 1366×768 (911×512) | `346-a11y-150pct-1366x768.png`; bottom-row clipping documented | PARTIAL (capture, measured tree, with caveat) |
| 200 % text | `a11y-text-200.png`; header degrades, chips/wedge sized | PARTIAL (capture, measured tree) |
| NVDA / Narrator, 12 steps | each stop announced with name and role | **UNTESTED / OWED** |
| High-contrast themes | shell renders; note unreadable spots | **UNTESTED / OWED** |
| 4K at 100 % | not measurable on this machine (2560×1392 at 100 %) | **UNTESTED / OWED** |
| Mixed DPI, two monitors, Browser/VST3 open | no crash; record seams (KI-21) | **UNTESTED / OWED** |

## 6.6 Hardware matrix (record every row; UNTESTED is not PASS)

The only machine evidenced by this tree is an **RTX 4070 Ti SUPER on a Ryzen 9 7950X3D**, Windows 11,
2560×1392 at 100 %. The intended two-machine topology is:

- **Host / Link sender:** this machine (7950X3D + 4070 Ti SUPER). It captures and encodes the Link
  pictures. On a quiet host, and with 14 cores busy, its CPU kept up at 4K60/4K120 with 0 skips; the
  C4 drop path only fired when 24 CPU processes starved the workers (4K120: 327 frames skipped, p95
  195 / max 274 ms, 0 disconnects — `RESULTS-PERF-BATCH.md` §"Ferrous Link — C4/C5 evidence"). That
  exercises the policy on one host; it is still not the receiver+encoder pair below.
- **Receiving + encoding machine:** Ryzen 9 3900X + RTX 2070 SUPER. It decodes the Link feed and
  runs the streaming/recording encode. The 2070S is **Turing NVENC**: H.264/HEVC encode, **no AV1**.
  This is the machine that decides whether the real pipeline holds up (CPU JPEG decode + NVENC
  session + the rest of the app), and it is **UNTESTED**.

Two-machine acceptance (owed): sender on the host, receiver on the 3900X, then a Link source in a
scene on the 3900X feeding an NVENC stream/record. Record hand-off p95/max, receiver decode rate,
`frames_idle_skipped`/`audio_chunks_dropped`, queue depth, dropped/skipped output frames, ENCODE ms,
CPU %, and the 2070S NVENC session/VRAM. The loopback numbers in `RESULTS-PERF-BATCH.md` are a lower
bound on latency, not the pair's result.

| Case | This machine | Evidence in the tree | Owed coverage |
|---|---|---|---|
| NVIDIA (RTX 4070 Ti SUPER) | exercised by verify/soak/package | verify + soak logs above | re-run all gates on the frozen payload |
| NVIDIA (RTX 2070 SUPER, Turing) | **UNTESTED** | — | two-machine Link receive + NVENC H.264/HEVC stream; no AV1; decode+encode contention on the 3900X |
| AMD Ryzen 9 3900X | **UNTESTED** | — | CPU JPEG decode at 1080p/4K, Link receive + NVENC output, audio, idle cost |
| AMD (RDNA) GPU | **UNTESTED** | — | launch, preview, WGC/DXGI, NVENC→FFmpeg encode, device loss |
| Intel (Arc / iGPU) | **UNTESTED** | — | same; CPU compositor fallback |
| WGC window capture | **no per-build capture CSV** | — | validation block 4 |
| WGC display capture | **UNTESTED on Qt** | — | validation block 4 |
| DXGI display capture | **UNTESTED on Qt** | — | validation block 4; held frames are not poolable |
| Game capture / exclusive fullscreen | **UNTESTED** | — | block 4; short black frame is a known limit |
| Camera (video device) | **UNTESTED** in this cycle | — | enumerate, capture, hot-unplug |
| Mic + desktop audio | exercised by the default soak scene | soak report (audio stream, 0.081 s) | device switch, mute, per-source routing |
| Audio hotplug (unplug/replug) | **UNTESTED** | — | record behaviour, restart requirement |
| OBS plugin host, real OBS 30–32 | **UNTESTED** (fixtures only, KI-30) | — | live tree, real button, restart, version 33 refusal |
| VST3 real plugin | **UNTESTED** (test bundle only) | — | load/edit/state; crash containment |
| Virtual camera consumer | **UNTESTED** (registration not run) | — | Windows 11 Camera/Teams sees it; Win10 absence |
| WebView2 Browser dock | exercised in verify | verify log | native-child DPI/input (KI-21) |
| Program projector on a second display | **UNTESTED** (open/close only) | verify cases 166/167 | fullscreen, Esc, unplug display, SSIM vs preview |
| Studio Mode on the GPU | smoke/capture only | `studio-mode-1440x725.png` | on/off `gpu-probe` series, take, device loss |
| HDR display toggle | **UNTESTED** (out of scope) | — | finding, not a regression |
| Refresh 144→240 Hz | **UNTESTED** | — | block 5 |
| Windows 10 | **UNTESTED** | — | install, launch, vcam task hidden, VC++ path |
| Remote control on LAN | **UNTESTED** (loopback only) | verify 194–203 | another machine, firewall, `ws://` only |
| Ferrous Link two PCs | **UNTESTED** (loopback only) | 2-min loopback soak; C4/C5 checker (one host, `RESULTS-PERF-BATCH.md`) | two-machine checklist, `docs/archive/wip/link-soak/CHECKLIST.md` |
| Live RTMP/RTMPS service | **UNTESTED** | — | Phase 2.6 with a throwaway key |

---

# Phase 7 — Version, names and hashes

## 7.1 Decide the version scheme before the RC

**Decided 2026-12-07: `1.2.0-beta.1`** ([`PRODUCT-DECISIONS.md`](PRODUCT-DECISIONS.md) #3). `Cargo.toml`
first, then the same string to `ISCC /DAppVersion`, and the zip and Setup names carry it; "Preview"
appears only in the installer's display name. Do **not** run `release.py prepare` for the beta (it
edits the egui notes) and do **not** push a `v1.2.0-beta.1` tag: `v*` publishes the egui build.

`BETA-RELEASE.md` §8.1: the workspace version (`1.1.6`) is shared with the egui release and names the
zip; tagging `v*` publishes the **egui** build. Decide whether the beta carries its own version and
whether `tools/release.py prepare X.Y.Z` runs for it (it also edits the egui release notes). Record the
decision in the sign-off block. **Do not tag.**

## 7.2 One version in every name

```powershell
Select-String -Path Cargo.toml -Pattern '^version'          # [workspace.package] version
Select-String -Path installer\FerrousQt.iss -Pattern '#define AppVersion|OutputBaseFilename'
Get-ChildItem target\qt-package -Filter 'FerrousStudio-Qt-*'
```

- **Pass:** the zip and Setup names both read `FerrousStudio-Qt-<version>-…`; the Add/Remove entry reads
  `Ferrous Studio <version> (Preview Build)` (decision #3: "Preview" only in the display name, and the
  install directory/Start-menu identity keeps a distinct suffix while the egui app can be installed
  beside it); `ISCC /DAppVersion=<version>` used the same string as `Cargo.toml`.
- `ui-qt/CMakeLists.txt` `project(ferrous_qt VERSION 0.2.0)` is internal only and names no artifact.
- **Status: OWED** — there is no Setup in `target\qt-package` at all now (the stale `1.1.6` one was
  deleted in the 2026-12-07 cleanup), so only the zip half of this item can be checked.

## 7.3 Hashes

```powershell
Get-ChildItem target\qt-package -File |
  Where-Object { $_.Extension -in '.zip', '.exe' } |
  ForEach-Object { "{0}  {1}" -f (Get-FileHash $_.FullName -Algorithm SHA256).Hash.ToLower(), $_.Name } |
  Set-Content target\qt-package\SHA256SUMS
Get-FileHash target\qt-package\FerrousStudio-Qt\ferrous_qt.exe -Algorithm SHA256
Get-FileHash target\qt-package\FerrousStudio-Qt\ffmpeg.exe -Algorithm SHA256
```

- **Pass:** `SHA256SUMS` lists the zip and Setup (lowercase hex, two spaces, name); the note quotes the
  same hashes plus `ferrous_qt.exe` and `ffmpeg.exe`; hashes are recomputed **after** any rebuild.
- **Status: PARTIAL** — no `SHA256SUMS` (zip + Setup) is in `target\qt-package`, but the dogfood pin
  does publish the two hashes that exist: zip
  `B9B8A1EF9605CC73E731BBE1127B07CE36132E4DF9C1D35617DBFC8D0FC0CFE7` (also written to
  `FerrousStudio-Qt-1.1.6-win64.zip.sha256`) and exe
  `FD0B9E1271EC35EF9F0C65AACB8A2351F64ABFFB595869475BF21FDDAFAFB82A`
  (`docs/archive/DOGFOOD-BUILD.md`). They belong to `f7effb6`, not to a frozen release commit, and there is no
  Setup hash. Recompute after Phase 4.

## 7.4 Self-signed build and SmartScreen (decision recorded)

**Superseded 2026-12-07:** the build is **self-signed** (`PRODUCT-DECISIONS.md` #1,
[`SIGNING.md`](../../SIGNING.md)) — the payload and Setup are signed with a certificate held outside the
repository, and SmartScreen still warns because a self-signed certificate has no reputation. Publish
the SHA-256 either way, and say "self-signed, SmartScreen warned on a clean machine" rather than
"unsigned". The checklist below still applies, in addition to `SIGNING.md`'s verify steps.

The preview is **self-signed** (`docs/SIGNING.md`, `BETA-RELEASE.md` §4). Signing is opt-in
(`package-qt.ps1 -Sign` signs the payload before the zip; `ferrous-sign.ps1 Sign -SetupOnly` signs the
Setup after ISCC); `FerrousQt.iss` and `qt.yml` still do not sign anything. Do not add a **CI** signing
step, and never tell testers to disable SmartScreen - a self-signed certificate does not remove it.

- [ ] Publish SHA-256 for the installer, the portable zip, `ferrous_qt.exe`, the `.cer` and
      `ffmpeg.exe` (recompute **after** signing; the signed bytes differ).
- [ ] Put the exact file names and hashes in the release note, next to one line saying the build is
      self-signed: tamper evidence and a publisher name once trusted, but SmartScreen still warns.
- [ ] Tell testers: download from the published URL, compare the hash, **More info → Run anyway**;
      optionally trust the `.cer` (Properties then reads `Valid` and shows the publisher, but the
      SmartScreen warning remains); never disable SmartScreen or add an exclusion. Keep KI-25 in the
      tester notes.
- **Status: OWED.**

---

# Phase 8 — Licence and source offer

## 8.1 The payload's licences

```powershell
Get-ChildItem target\qt-package\FerrousStudio-Qt\licenses
Test-Path target\qt-package\FerrousStudio-Qt\LICENSE
Test-Path target\qt-package\FerrousStudio-Qt\THIRD-PARTY-NOTICES.md
Select-String -Path target\qt-package\FerrousStudio-Qt\licenses\COMPONENTS.md -Pattern 'Qt 6|KDDockWidgets|FFmpeg|WebView2'
```

- **Pass:** every declared licence staged (the payload's `licences` list — 13 at the 2026-12-07 pin,
  14 once `licenses/Ferrous-SOURCE.md` joins the manifest); `licenses/COMPONENTS.md` names Qt 6
  (LGPL-3.0-only, dynamic, app-local, replaceable), KDDockWidgets (GPL-2.0-only OR GPL-3.0-only,
  recipient's choice, this build uses v3), FFmpeg
  (GPL-3.0-only, separate executable), WebView2 SDK, VST3 test bundle, VC++ redistributable; Qt
  LGPL/GPL texts + `Qt-SOURCE.md`; `ffmpeg-LICENSE.txt` + `FFmpeg-SOURCE.txt`; KDDW's GPL texts (not only
  the 411-byte pointer); `THIRD-PARTY-NOTICES.md`; `LICENSE`.
- **Audit covers:** a missing/truncated licence, a GPL-only Qt module (Charts, Quick 3D, Graphs, Virtual
  Keyboard, Timeline, Lottie), an undeclared DLL. The audit passing is not a legal review.
- **Notices file:** `THIRD-PARTY-NOTICES.md` carries Qt 6, KDDockWidgets, the Streamlabs/TikTok
  derivation, WebView2, FFmpeg and the original sounds to match `licenses/COMPONENTS.md`. Its
  remaining "Release owner must confirm" blocks (Qt offer contact, WebView2 runtime terms, FFmpeg §6
  offer form, the Streamlabs upstream SPDX) must be answered before publication; the KDDW SPDX block
  was resolved on 2026-12-07 (`GPL-2.0-only OR GPL-3.0-only`).
- **Status: PARTIAL** (payload files and notices present; owner confirmations and the source-offer
  decisions in 8.2 still open).

## 8.2 Corresponding source and the written offer

Decide and record **before** publishing (`BETA-RELEASE.md` §8.7, `QT-LICENSING.md` §5):

- [ ] The exact Ferrous tag/commit, the Qt pin (6.8.3, `win64_msvc2022_64`, source URL) and the FFmpeg
      build (`N-129410-g7deb6639f9`, asset `ffmpeg-N-129410-g7deb6639f9-win64-gpl.zip`).
- [ ] `licenses/Qt-SOURCE.md` and `licenses/FFmpeg-SOURCE.txt` name the live source location for **this**
      build and a three-year written offer with a working contact. The packaged `Qt-SOURCE.md` names
      `<https://github.com/KelboLive/FerrousStudio/issues>` (not the draft `licensing@…` address in
      `QT-LICENSING.md` §2); confirm that contact is intended to receive source requests.
- [ ] The Ferrous corresponding source for the exact commit is available at the same time as the binary.
- [ ] No hash-lock, anti-tamper, DLL allow-list or signing of Qt that prevents replacement; Qt stays
      app-local under `{app}`.
- [ ] Replacement test on a clean machine: swap `Qt6Core.dll`/`Qt6Gui.dll` (then separately
      `platforms\qwindows.dll`) for a locally built Qt of the same minor; the app starts.

## 8.3 FFmpeg

`ffmpeg.exe` ships unsigned as a separate GPLv3 program (option A, accepted 2026-12-04). Publish its
SHA-256 (7.3), keep `ffmpeg-LICENSE.txt` and `FFmpeg-SOURCE.txt`, and never claim its presence is a
signature or that `ffprobe` ships.

---

# Phase 9 — Notes, known limitations and scope reconciliation

## 9.1 Make the shipped scope and the notes agree

The tree has moved past `BETA-RELEASE.md` §1.1/§1.2 in several places. Before publishing, the owner
must either update the scope tables or exclude the lanes; the notes must describe what actually ships.

| Now in the tree | Binding doc still says | Action |
|---|---|---|
| Studio Mode implemented (`docs/archive/wip/ui-parity/STUDIO-MODE.md`, `studio-mode-1440x725.png`) | §1.2: post-beta, `available:false` until a preview ring exists | owner: ship (lift §1.2) or exclude; notes follow |
| Program + source projector windows (`PROJECTOR-OUTPUT.md`, `SOURCE-PROJECTOR.md`) | §1.2: "no renderer or projector window" | owner decision; scene/multiview projectors still refuse |
| Transition GPU mix pass (`TRANSITIONS-GPU.md`) | §1.2: "GPU mix pass would remove two read-backs" | owner decision; live 4-state GPU proof still owed |
| Canvas direct editing on both canvases (`CANVAS-EDITING.md`) | KI-03 says "preview is output only" | update KI-03 and the notes |
| Soundboard playback (`SOUNDBOARD-PLAYBACK.md`) | KI-14 says "plays no audio" | update KI-14; audible run still owed |
| GitHub update check (`UPDATE-CHECK.md`) | notes say "no update check"; §1.2 says unsigned check shipped | update notes; signed-manifest path still unwired |
| Studio/master monitor + limiter (`AUDIO-MASTER-LIMITER.md`) | KI-12 partially; D3 said "leave absent" | update notes and KI-12 |
| System tray, Report a problem, drag files onto Sources, paste image (`docs/archive/wip/ui-parity/PLATFORM-SHELL.md`, `e104c9d`) | §1.1 lists no tray or drop path; the tester notes say "report with View → Save diagnostics" | owner: confirm all four are in the beta scope (they add no GPU work); the notes then describe them |
| Loudness verdict/target + status-bar stream health row (`51a4c73`, `f8f6289`) | §1.1 says "loudness" for the Mixer without the target/verdict; no health row | describe both in the notes; the row reads existing bridges, it adds no sampling |

`docs/KNOWN-ISSUES.md` rows KI-01 (projector), KI-03 (studio/transitions/canvas), KI-09 (update check),
KI-14 (soundboard) and the BETA-RELEASE §1.1/§1.2 tables are the concrete stale ones found. Re-read the
whole page against the frozen build; a fixed-but-still-listed row costs a test cycle.

## 9.2 The limitations list that must ship

Every one of these is true in this tree and belongs in the release note / `KNOWN-ISSUES.md`:

- Unsigned build; SmartScreen warns; "Unknown publisher" (KI-25).
- KDDW 2.5.1: no tab reordering, no side bars, no tab activation highlight fix, one scene graph per
  floating window (KI-20).
- No multiview **grid** output; scene/multiview projectors refuse with a reason.
- No HDR/10-bit; everything is SDR 8-bit (KI-04).
- VST3 hosts and edits but routes no audio; plugins run in-process (KI-13).
- Mixer solo/master and a live device switch are runtime-only (KI-12); loudness is per track (KI-11).
  The loudness **verdict/target** is a shell preference derived from the existing readings (default
  −14 LUFS; Broadcast −23 / Custom are labels, not a processing change), and the "Peaks clipping" chip
  is a true-peak indicator above −1 dBTP, not a limiter.
- The status-bar **stream health** row's Encoder reading is the *configured* encoder (the outputs JSON
  has no encoder name), its Dropped count is the active output's skip counter since that output
  started (not the app-bar engine-wide drops), and its loudness only refreshes while the Mixer dock is
  visible.
- The system tray needs a desktop with a notification area; Close to tray is off by default. Report a
  problem saves a diagnostics zip **locally** and opens the issues page — nothing is uploaded.
- OBS plugin sources are unproven against a real OBS host; OBS 30–32 only; a setting edit stores only
  the changed key (KI-30, KI-32).
- Remote control is plain `ws://`, 36 requests, no Studio Mode requests (KI-17/18) — recheck whether the
  studio requests still return 205 now that Studio Mode exists.
- Virtual camera is a machine-wide Media Foundation source, Windows 11 only, one owner at a time
  (KI-29).
- `ffprobe` is not shipped; a missing/quarantined `ffmpeg.exe` blocks Start before queueing (KI-15).
- Soundboard ducking has no dock control and is live-only; no per-pad engine stop; a global Hold pad is
  one-shot (soundboard doc §7, KI-22).
- Per-source CPU/GPU cost is not exposed (KI-24).
- A legacy scene/source document can still retarget by index/name if it predates stable ids (KI-27);
  editing a capture source reopens the device (KI-28).
- Mixed DPI with native child windows and assistive tech are unverified (KI-21, KI-26).
- OBS import is one collection per pass (KI-10).
- No templates, scene doctor, watchdog incidents, loudness advice, automation, chat rules, Help menu
  (KI-09).

## 9.3 Check every claim against §1.1

If a bullet is not in the left table of `BETA-RELEASE.md` §1.1, it is a bug in the note, not a feature.
A performance claim needs a measured before/after (`GPU-BUDGET.md` is binding); a pixel/quality change
needs SSIM/VMAF parity. Do not quote the older payload/soak numbers from `BETA-RELEASE.md` §2/§5 —
they belong to earlier builds.

---

# Phase 10 — Owner sign-off

All must be yes. Nothing is uploaded, tagged or published before this block is filled and signed.
Attach the evidence paths; a line that says "passed" without a file is not evidence.

```text
Release:            Ferrous Studio Qt beta  <version>
Commit:             <full SHA>   (git status --porcelain empty before and after packaging)
Branch:             ui/modern-shell
Exe SHA-256:        <ferrous_qt.exe>
Zip:                FerrousStudio-Qt-<version>-win64.zip   <SHA-256>   <bytes>
Setup:              FerrousStudio-Qt-<version>-Setup.exe    <SHA-256>   <bytes>
Bundled FFmpeg:     N-129410-g7deb6639f9                    <SHA-256>
Build host:         <CPU / GPU / driver / Windows build / display mode + DPI>
Owner decisions:    version scheme (BETA-RELEASE §8.1) = ______ ; publish path (§8.2) = ______ ;
                    scope of Studio Mode / projectors / GPU transitions = ______ ;
                    licence source offer (§8.7) = ______
```

| Gate | Required result | Evidence path | Status |
|---|---|---|---|
| 0. Freeze | clean tree at a named commit | terminal output | OWED |
| 1.1 Tests | 0 failed, 0 TIMEOUT | `summary.csv` | PARTIAL (stale) |
| 1.2/1.3 Lints/format | exit 0 | terminal logs | OWED |
| 1.4 FFI header | regeneration is a no-op | empty diff | OWED |
| 2.1 `--verify` + restore | `RESULT=PASS`, `[verify] verify done`, layout restored | verify log, screenshots | PARTIAL (c30bf9b/e104c9d batch, dev exe) |
| 2.2 `bench-all` Quick/Full/Soak | `[bench] result=PASS` each | `run-*.json` | OWED |
| 2.3 Pipeline budget | exit 0, six scenes | log | RECORDED |
| 2.4 GPU attribution | studio / projector / transition / corner series | CSVs | OWED |
| 2.5 Link soak | `RESULT=PASS` 30 min | `report.txt` | PARTIAL (2 min + C4/C5 on one host; 30 min OWED) |
| 2.6 Live ingest | probe PASS + ffprobe flv/h264/aac; real key | `stream-proof.json`, ffprobe output | PARTIAL — loopback PROVEN 2026-12-07 (7,446,738-byte FLV, h264 1280x720@30 + aac); real key OWED |
| 3. Package | audit passed, zip written, 15 DLLs | packaging log, `launch-summary.txt` | PARTIAL (dogfood payload) |
| 3.5 Bundled FFmpeg | pinned version + hash + licence | terminal output | PARTIAL |
| 4. Installer | `Successful compile`; guard | `iscc.log`, Setup | PARTIAL (2026-12-03 compile, never run; no Setup in the tree) |
| 4.2–4.5 Clean VM install/uninstall/coexistence | all steps pass, recordings untouched | screenshots, logs, transcripts | OWED |
| 5. Launch preflight | FFmpeg gate, 15 DLLs, staged KDDW, first frame | `launch-summary.txt`, log, screenshots | PARTIAL/OWED |
| 6.1 Hardware report | verdict read, `ATTENTION` resolved/recorded | `.md`/`.json` | OWED |
| 6.2 30-min soak | PASS thresholds | `.report.txt` | PARTIAL (older artifact) |
| 6.3 Validation blocks 1–8 | no failures; skips named | notes, CSVs, screenshots | OWED |
| 6.4 Stream half | manual stream + recording, both `IDLE` | notes, dashboard screenshot | OWED |
| 6.5 A11y/DPI | automated PASS; NVDA/high-contrast/mixed-DPI run | verify log, captures | PARTIAL |
| 6.6 Hardware matrix | every row run or marked UNTESTED | this table | OWED |
| 7. Version/names | one version everywhere | filenames, Add/Remove | OWED |
| 7.3 Hashes | `SHA256SUMS` matches uploads | `SHA256SUMS` | PARTIAL (dogfood zip + exe only; no Setup) |
| 7.4 Unsigned note | hash + SmartScreen text published | release note | OWED |
| 8. Licences/source offer | texts, notices, source decision | payload `licenses/`, notice | PARTIAL |
| 9. Notes/limitations | scope and known issues agree | BETA-NOTES, KNOWN-ISSUES | OWED |

**Owner sign-off**

```text
I approve the exact file list above for distribution, the stated scope and the self-signed
build/SmartScreen wording. Nothing is tagged or uploaded without a separate instruction; local
self-signing is a build step, not a publication.

Name:        ____________________     Date: ______________
Signature:   ____________________
Artifacts approved (paths + hashes): ______________________________________________
```

## What "done" is not

- A smoke run is not the full `--verify`; a dev-build exe is not the packaged payload; an early wrapper
  exit is not a soak; an `INVALID` bench phase is not a pass; a loopback listener is not a live service;
  a fixture OBS plugin is not OBS; a 125 %/150 % window resize is not NVDA or a second monitor.
- Do not edit `release/` or `dist/`, do not tag, do not sign, and do not re-upload a previous build's
  file in place.
