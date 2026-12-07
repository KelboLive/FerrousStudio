# ACCEPTANCE — one command, one release evidence bundle

`tools/acceptance.ps1` runs the release evidence stages in dependency order and writes one bundle.
"Can this build be accepted?" is a single Full run with a single report, not a folder of separate logs.

```powershell
pwsh -File tools/acceptance.ps1 -Mode Full
```

The bundle is:

```text
<OutDir>\
  acceptance.json       ferrous.acceptance v1: commit, dirty diff, per-stage state/measured numbers,
                        gates, artifact hashes, notProven, verdict
  acceptance.md         the stage table, explicit gates, hashes, "what is not proven", stage detail
  logs\                 one log per stage, plus the raw stdout/stderr of every command
  verify\               the full --verify screenshots, profile, engine log (fresh each run)
  soak\                 soak.json/soak.md/samples.csv and compare.json/compare.md
  link\                 overload.json and idle.json
  package\              the staged FerrousStudio-Qt payload, zip and Setup
  dirty.diff            only when the tree was dirty (Full -AllowDirty / Quick / stage)
  dirty-status.txt      the porcelain status plus the untracked list
```

`OutDir` defaults to `target\acceptance\<mode>-<stamp>`. Anything under `release\` or `dist\` is
refused before a stage starts; the tools write only `target\`, `%TEMP%` or the bundle.

## Stages, commands, pass rules, duration

| # | Stage | Command | Artifact | Pass rule | Time |
|---|---|---|---|---|---|
| 1 | `tests` | `cargo test --workspace --release`; `cargo clippy --workspace --all-targets -- -D warnings`; `cargo fmt --all -- --check` | `logs\tests.log` + per-command logs | all three exit 0; test passed/failed counts recorded | 4–10 min |
| 2 | `pipeline-budget` | `pwsh -File tools/pipeline-budget.ps1` | `logs\pipeline-budget.log` | exit 0 **and** `PASS: no regressions in 6 scene(s)`; the six work means are recorded | ~5 min |
| 3 | `verify` | `<exe> --verify --verify-dir <OutDir>\verify`, then `--verify-restore` | `logs\verify*.log`; `verify\` screenshots | exit 0; `failures=0`; `RESULT=PASS`; `[verify] verify done`; ≥10 screenshots; a11y 0 unnamed/0 contrast failures; restore restored | 8–12 min |
| 4 | `soak-app` | `pwsh -File tools/soak-app.ps1 -Minutes 30 -OutDir <OutDir>\soak -Exe <exe> -Keep`; then `soak-compare` if `-Baseline` | `soak\soak.json`, `soak.md`, `samples.csv`, `compare.*` | exit 0 and `soak.json` verdict PASS; compare not REGRESSED (WORSE/UNMEASURED = PARTIAL) | 30 min Full; 5 min Quick `-IncludeSoak` |
| 5 | `soak-link` | `pwsh -File tools/link-idle-check.ps1 -Mode overload` and `-Mode idle`, `-Keep` | `link\overload\overload.json`, `link\idle\idle.json` | both exit 0 and JSON verdict PASS | ~4 min |
| 6 | `package` | `pwsh -File tools/package-qt.ps1 -OutputDir <OutDir>\package`; `-Sign` optional | zip, staged `ferrous_qt.exe`, `verify\launch-summary.txt` | exit 0; zip + staged exe exist; launch summary says alive; hashes recorded | 4–8 min |
| 7 | `installer` | `ISCC.exe /Q /O<package> /DAppVersion=<version> /DQtPayload=<staged> installer\FerrousQt.iss` | `<version>-Setup.exe` | ISCC exit 0 and Setup exists; Inno absent = **PARTIAL** with the reason | ~1 min |
| 8 | `payload-audit` | `pwsh -File tools/check-payload-parity.ps1`; `pwsh -File tools/check-payload.ps1 -PayloadDir <staged>` | `logs\payload-*.log` | both exit 0; file/DLL/licence counts recorded | <1 min |

Skipped prerequisites are `SKIPPED` with a reason, not a false PASS: `soak-link` without the release
`link_soak.exe`; `installer` without a staged payload or Inno; `payload-audit` without a package.

## Modes and selection

| Selection | What runs | Duration |
|---|---|---|
| `-Mode Full` (default) | all eight stages | ~55–80 min plus a cold cargo/CMake build |
| `-Mode Quick` | `tests` + `verify` (the cheap gate tier) | ~15–25 min on a warm tree |
| `-Mode Quick -IncludeSoak` | Quick plus `soak-app -Minutes 5` | +5 min |
| `-Stage <name>` | one stage; if `-OutDir` has an `acceptance.json`, resumes that stage into the bundle | stage time |
| `-From X -To Y` | a contiguous range in the order above | range time |
| `-DryRun` | prints every command, artifact, pass rule and duration; writes nothing and launches nothing | seconds |

`-Stage` cannot be combined with `-From/-To`. A stage name that is not in the mode's subset can
still be run explicitly (`-Stage package`), which is how packaging-only or verify-only resumes work.

A **resume** requires the same commit: if the existing `acceptance.json` commit differs from `HEAD`,
the script refuses with exit 3. The selected stage's result and log are replaced; the other stage
results, their hashes and logs stay. The report's `scope.resumed` is true. Resuming `package`
invalidates the prior `installer` and `payload-audit` results because their evidence came from the
old payload; re-run them, or use `-From package -To payload-audit` in one resume. Resume a packaged
verify after packaging with:

```powershell
pwsh -File tools/acceptance.ps1 -Stage package -OutDir target\acceptance\2026-12-08
pwsh -File tools/acceptance.ps1 -Stage verify -OutDir target\acceptance\2026-12-08 `
  -VerifyExe target\acceptance\2026-12-08\package\FerrousStudio-Qt\ferrous_qt.exe
```

## Gates the report states explicitly

| Gate | State rule |
|---|---|
| full `--verify` 0 failures | `PASS` only with exit 0, `failures=0`, `RESULT=PASS`, `verify done`, ≥10 screenshots; partial a11y/restore is `PARTIAL`; otherwise `FAIL` |
| `pipeline-budget` PASS (6 scenes) | `PASS` only with exit 0 and the six-scene `PASS:` line; exit 2 is `FAIL` (regression) |
| soak-app gates | `PASS` only with `soak.json` verdict PASS and the soak's own gates; compare `REGRESSED` = `FAIL`, `WORSE`/`UNMEASURED` = `PARTIAL` |
| soak-link gates | `PASS` only when overload and idle both PASS |
| signed-or-not | `SIGNED` (payload + Setup), `PARTIAL` (payload only / signing requested but missing), or `UNSIGNED`; never silently assumed |
| two-machine Link/network | **OWED** always; never PASS in this harness |
| clean VM / Windows Sandbox install | **OWED** always; never PASS in this harness |
| installer | `PASS` only when ISCC produced a Setup; Inno absent = `PARTIAL`; no clean-VM install is claimed |
| payload audit | `PASS` only when parity and the independent payload check both exit 0 |

The overall verdict is:

* **PASS** — every stage in this scope passed. The OWED manual items are listed in "What is not
  proven"; a Full PASS is the automated bundle, not the whole release checklist.
* **PARTIAL** — a selected stage was skipped or partial, or a gate could not be measured. Not
  release-acceptable until the reason is resolved.
* **FAIL** — a selected stage failed.

Exit codes: `0` PASS, `1` FAIL, `2` PARTIAL, `3` refused/setup (dirty Full, another shell, an
existing bundle without `-Stage`, an unsafe output path, a bad baseline).

## "What is not proven"

Every bundle carries this section. Fixed items, regardless of stage results:

* **Two-machine Link/network evidence — OWED.** The Link loopback has one clock and no NIC; DNS,
  NAT, firewalls, latency, reconnect over a real network and a second PC's ingest are not proven.
* **Clean Windows VM / Windows Sandbox install, uninstall, coexistence — OWED.** The installer is
  compiled and hashed, but not installed on a fresh OS here.
* **Live RTMP ingest with a real service key — OWED.** The loopback listener proves handshake,
  muxing, encode and flush; it does not prove service auth, TLS, CDN rules or internet delivery.
* **NVDA/Narrator, Windows high contrast, 4K at 100 %, mixed DPI — OWED.** The `--verify` a11y block
  is automated; the owner checklist is manual.
* **Hardware matrix / validation day — OWED.** `docs/VALIDATION.md` blocks 1–8 and the hardware
  matrix are not run by this script.
* **Packaged-payload verify — OWED unless `-VerifyExe` is the staged payload.** The default verify
  is `ui-qt\build\ferrous_qt.exe`; the report names the exe and points at the resume command above.
* **Signed Setup — PARTIAL/UNSIGNED when applicable.** `package-qt -Sign` signs the staged payload;
  the Setup compiled after it is unsigned unless `tools/ferrous-sign.ps1 Sign -SetupOnly` is run.
  Self-signed is tamper evidence, not SmartScreen reputation.
* **Installer clean install/uninstall — OWED** while the clean-VM item is OWED.
* Every stage that is `SKIPPED` or `PARTIAL` is listed with its reason; every Full stage not in a
  Quick/Stage scope is listed as `NOT IN SCOPE`.

## Dirty trees, locks, and safety

* **Full refuses a dirty tree** (`git status --porcelain` must be empty) unless `-AllowDirty`. With
  `-AllowDirty`, `dirty.diff` and `dirty-status.txt` are written and hashed; the bundle is marked
  dirty and is not release evidence. Quick and `-Stage` also record the diff but do not refuse.
  `-DryRun -Mode Full` on a dirty tree prints the warning and the plan; it does not refuse.
* **One `ferrous_qt` at a time.** If any selected stage needs the shell (`verify`, `soak-app`,
  `package`), the harness refuses with exit 3 when a `ferrous_qt` (or the `-VerifyExe` basename) is
  live. The app holds its own single-instance profile lock (`qt-shell.lock`) inside the fresh
  `--verify-dir` profile; the soak takes its own `ferrous-soak-app.lock`.
* **Verify lane lock.** The verify stage takes `%TEMP%\ferrous-qt-verify.lock` for its duration and
  refuses if another verify lane holds it. `CLAUDE.md` refers to a lane lock "described in
  docs/QT-CI.md", but that file currently names no lock file; this is the lane lock the harness uses.
  The app's own `qt-shell.lock` is inside the verify profile, not this file.
* **Acceptance run lock.** `%TEMP%\ferrous-acceptance.lock` serializes whole bundles; a second run
  refuses with exit 3.
* **Unsafe output.** Anything under `release\` or `dist\` is refused. The package output must not be
  the bundle folder or a parent; an existing non-empty package folder outside the bundle is refused
  rather than deleted.

## Freeze evidence and the release checklist

The bundle is the freeze evidence Phase 0.5 asks for: the commit id, the dirty state/diff, every
stage's measured numbers, the artifact SHA-256s and the explicit OWED items. Accept a Full PASS only
when the tree is clean (or `-AllowDirty` is a deliberate non-release run), the `--verify` log is the
full suite, the soak matches the accepted baseline, and "What is not proven" is either resolved or
signed off separately.

The release checklist Phase 0.5 cross-link belongs after its `**Status: OWED**` line:

```markdown
**Freeze evidence bundle:** run `pwsh -File tools/acceptance.ps1 -Mode Full` on the frozen commit
and keep the bundle; see [`wip/perf/ACCEPTANCE.md`](wip/perf/ACCEPTANCE.md). It records the commit,
stage logs, artifact hashes, the full-verify/pipeline/soak gates and the two-machine/clean-VM items
as OWED.
```

`docs/RELEASE-CHECKLIST.md` was already modified in the working tree when this lane was written, so
that edit is reported rather than made here.

## Validation hook

`-SelfTest` runs `selftest-pass` and `selftest-fail` through the real stage runner, report writer and
exit-code path; it never touches cargo, the shell, the package or the installer:

```powershell
pwsh -File tools/acceptance.ps1 -SelfTest -Stage selftest-pass -OutDir $env:TEMP\acc-selftest-pass
pwsh -File tools/acceptance.ps1 -SelfTest -Stage selftest-fail -OutDir $env:TEMP\acc-selftest-fail
pwsh -File tools/acceptance.ps1 -SelfTest -OutDir $env:TEMP\acc-selftest-both
```

The first exits 0 with a PASS report; the second exits 1 with a FAIL report; the third runs both and
exits 1 with one PASS and one FAIL stage. `-SelfTest -DryRun` prints the fake plan.

## Known limits

* The stage runner does not retry. A flaky cargo/Qt/GPU failure fails the stage and the report says
  so; re-run the stage with `-Stage` on the same bundle.
* The Full sequence is long (`soak-app` alone is 30 min). Quick is the fast gate tier; it does not
  include pipeline-budget, soak, package, installer or payload audit.
* The 5 s soak sampler is not a profiler; the soak report's own `docs/wip/perf/SOAK-APP.md` states
  its limits.
* The two-machine, clean-VM, real-service and manual-a11y items cannot be automated here; they are
  OWED by construction.
