# Shipping the Qt beta (historical)

> **Historical record. Do not run these steps.** The Qt shell and its packaging/CI were removed on
> 2026-12-09; this page describes tag `qt-dogfood-2026-12-08-b2`. The classic app's artefact is built
> by `tools/package-app.ps1`.

Operational page for putting the Qt shell (`ferrous_qt.exe`) in front of beta users. It is
written for the owner: what goes out, in what order to check it, what to publish, what to say, and
what to do when a build is bad. It does not replace the deep documents it cites.

> **Status (2026-12-09): historical — the Qt shell is removed.** The shell described here was frozen
> at `qt-dogfood-2026-12-08-b2` (`df857c8`) and removed on `cleanup/remove-qt` (`baabbad`). The
> classic egui app is what ships. Keep this page as the record of the Qt beta plan; the live release
> documents are [`BETA-NOTES.md`](BETA-NOTES.md), [`BETA-READINESS.md`](BETA-READINESS.md) and
> [`PACKAGING.md`](../PACKAGING.md). Nothing below is rewritten.

Companions: [VALIDATION.md](../VALIDATION.md) (validation day),
[KNOWN-ISSUES.md](qt/KNOWN-ISSUES.md) (the page testers read and quote), [USER-GUIDE.md](qt/USER-GUIDE.md)
(what users read),
[FFMPEG-STRATEGY.md](FFMPEG-STRATEGY.md) (the accepted FFmpeg decision and its measured sizes). The
shipping egui release is a different pipeline: [RELEASING.md](../RELEASING.md).

Branch: `ui/modern-shell`. The Qt shell is **not** the `dist` payload; the egui app is still what
a normal user downloads.

## 1. Scope

### 1.1 What the beta includes

Verified against the tree on 2026-12-04 at HEAD `6e0ae14`, **including the branches that must merge
before the freeze**: `feat/source-editor` (data-driven Add Source and the per-source editor),
`feat/obs-properties` (OBS properties/click). A row marked *branch* ships only if that branch is
merged and re-verified; the release must name the commit it was built from.

| Area | In the beta | State |
|---|---|---|
| Engine lifecycle, event pump, shared-texture preview | real engine (`ferrous_ffi.dll`), async start, 60 fps preview, LUID check; the CPU mirror preview is disabled while the ring is the source | committed |
| Persistence | Qt-owned store (`%APPDATA%\Ferrous\Ferrous Studio Qt Shell`), atomic writes, crash-safe, `.bak`/`.bad`, migration adopts the classic files once | committed (`d3238e8`) |
| Scenes / Sources / Properties | data-driven Add Source from the catalog with grouped menu and pick-first creation, generated per-source editor, monitor/window/camera/audio/scene/file pickers, stable device ids, missing-device banner with Re-pick | branch (`feat/source-editor`) |
| Nested scenes and clones | filters apply, rename rewrites references, cycles refused, depth truncation reported, clone removal pinned | committed (`4947bb5`) |
| Transitions | picker for all eight engine kinds (cut, fade, fade_to_color, swipe, slide, stinger, track matte, luma wipe), collection default plus per-scene override | committed (`6e0ae14`) |
| Controls | record, stream, replay, virtual camera; queued lifecycle with real completion; a failed start points at Diagnostics | committed |
| Mixer | channels, faders, mute, solo, master, loudness, live devices, per-source audio block (volume/mute/tracks/monitor/sync) and balance | committed (`a161b18`, `50e6430`, `eadb1b8`) |
| Outputs | recovery into a new segment, forced IDR, replay restart with queued Save, recovered segments joined into one `(joined)` file | committed (`30e6dea`, `06ec912`) |
| GPU device loss | detection, rebuild, output survival, `gpu` stats, Qt banner and preview re-open | committed (`9b30ab7`..`35a2f1e`) |
| FFmpeg | pinned GPL build bundled, licence + source offer, pre-flight at launch and Start gate before Record | committed (`eb26560`, `2ff262c`) |
| Virtual camera and OBS plugin host | `ferrous_vcam.dll` registered as an MF source, `ferrous-obs-host.exe` staged, one-start failure for unsupported OBS | committed (`32b0c39`, `0772d45`) |
| Packaging payload | one manifest (`installer/payload.manifest.json`) drives staging, the installer guard and the audit; imports, undeclared DLLs and licences are checked mechanically | committed |
| OBS plugin sources | type list + properties/click ABI, status and Retry UX | branch (`8fadce3`, `feat/obs-properties`) |
| Remote control | 36 requests, opt-in `wss://`, preview-scene event/fields, clear 506s until studio exists | committed (`cb91799`, `e40c7f9`) |
| Hotkeys | record-a-chord, conflicts, retry, one-shot global Hold | committed |
| UI | design tokens, dock rails, grouped toolbar, Phase 2 Settings/dialogs, dev chrome behind diagnostics | committed (`b47f2af`, `6e0ae14`) |
| Docks and themes | 16 docks, save/restore/reset layout, three themes | committed |
| Link | sender/receiver panel with quality and reset | committed (`53a2aea`, `64dce9a`); one-host C4/C5 measured, two-machine pair owed |

The known gaps inside those areas belong in the release note and
[KNOWN-ISSUES.md](qt/KNOWN-ISSUES.md); see §6.

### 1.2 What is explicitly not in the beta

Owner decision, 2026-12-04: **the beta is the merged P0 set plus the OBS plugin UI, the
accessibility/DPI pass, and a package + soak.** The items below are post-beta even where parts exist.

| Deferred item | What the tree actually has | Why it is post-beta |
|---|---|---|
| Multiview / projector **output** (P1-6) | config v2 (`projectors[]`, `output`) validates and previews; no renderer or projector window | 114-148 h; needs the target set and a GPU-budget proof |
| Studio mode | engine state, preview routing, events and FFI landed; `available:false` until a preview ring exists; three remote requests still 506 | Render half pending (target set + measurement) |
| Transitions GPU mix pass | the picker and the CPU blend ship; a GPU mix pass would remove two read-backs and a re-compose | Quality/perf, not parity |
| Scene groups | nested scenes and clones work; groups are designed (`DESIGN-SCENE-GROUPS.md`) but not implemented | 80-122 h |
| OBS plugin **form** polish | properties/click ABI and the generated form plan | Needs the form built on the source editor |
| Panels for library ABIs | templates, scene doctor, watchdog, loudness advice, automation, chat rules, stream services, update: ABIs exist, no panels | Library-only |
| HDR / 10-bit (P2-3) | preview is BGRA8; RGBA16F reserved and refused | Product decision |
| Real TDR / hardware matrix | forced-loss testing only; no real TDR on this machine yet | Hardware day |
| Signed update check | Qt ships the **unsigned GitHub releases check** (`UpdateBridge`, About → Check for updates; `docs/archive/wip/ui-parity/UPDATE-CHECK.md`); the signed-manifest path (`ferrous-update-ffi`) has no published manifest URL/key and is still not wired | GitHub check shipped; signed path not wired |

**Scope status 2026-12-07.** The table above is the owner decision as recorded on 2026-12-04 and is
not changed here. Three of its post-beta lanes have since been implemented and gated in the tree:
Studio Mode (`docs/archive/wip/ui-parity/STUDIO-MODE.md`), projector output (program and source windows,
`docs/archive/wip/ui-parity/PROJECTOR-OUTPUT.md`, `SOURCE-PROJECTOR.md`) and the transitions GPU mix
(`docs/archive/wip/ui-parity/TRANSITIONS-GPU.md`). Their lane gates landed with them; the live GPU-budget
series and a real second-display projector run are still owed. `docs/archive/BETA-NOTES.md` §7 describes them
and the evidence still owed. The owner must reconcile the beta scope before a cut: either lift the
post-beta decision for the lanes that ship (then re-verify the packaged build against §2 and §5.2), or
keep them out of the build and out of the notes. The tree was not frozen when this note was written.

**Rule for the owner:** if a bullet in §6 or the release note is not in the left table of §1.1,
it is a bug in the note, not a feature.

### 1.3 The egui shell is in maintenance (soft freeze, owner decision 2026-12-04)

`app/` is the shipping 1.1.x egui shell. From this date it receives **fixes only**; the Qt shell is
the next release. The freeze exists because a second UI doubles the cost of every feature and lets
the two shells drift (per-source audio existed in egui and not Qt, persistence in neither,
Qt-only preview read-backs). Freezing is a rule for the future, not a judgement on the past: the
only `app/` work in the last release cycle was three idle/pointer repaints and 23 lines of
mechanical compile fixes for shared engine changes.

**Allowed in `app/` — each one must say which bullet it uses in the commit message:**

1. Crash, hang, data-loss or security fixes.
2. A regression in capture, encode, output, audio or Link parity with the engine.
3. Hardware compatibility (driver, device loss, DPI on a display the owner can name).
4. **Mechanical** updates forced by a shared change: a new `SourceConfig` field, a new
   `EngineEvent` arm, a renamed symbol. Pattern-matching exhaustiveness and field defaults, no new
   behaviour.
5. A build fix that keeps `cargo check --workspace` green.

**Not allowed:** new panels, new settings or schema fields, new source kinds, styling or design
tokens, navigation changes, new hotkeys, and performance work that is not a regression.

**How it is enforced:** a change touching `app/` that does not name one of the five bullets above
does not merge. Mechanical fixes (4) should be the smallest edit that compiles; "while I am here"
additions are a feature and belong in Qt.

**What the freeze does not stop:** the engine, capture, encoders, outputs, Link, audio, plugins,
the OBS host and the whole `ferrous-ffi` surface keep moving for both shells. A shared change still
lands once and must keep the egui consumer compiling. Freezing the shell does not freeze the
product.

**Cost, stated plainly:** 1.1.x users stop getting features and keep getting fixes; the gaps egui
closes today (its mixer is more complete) must be closed in Qt, not in egui; and the release note
needs one sentence saying so, or testers will keep asking why two builds behave differently.

**Exit:** the freeze lifts when the Qt shell reaches the P0 set in
[PARITY-MATRIX.md](PARITY-MATRIX.md) (persistence → source editor → per-source audio) **and** a
packaged Qt beta passes the 30-minute soak, or when the owner says so in writing. Until then, an
`app/` feature task is a scheduling error, not a scope debate.

## 2. Pre-flight checklist

Run in this order from the repository root, on the machine that will produce the artifacts.
Every command below exists in the tree. Do not run a publish step until §5's go/no-go passes.

Before step 1, freeze: `git status --porcelain` must be empty, and the build must come from a
named commit. A release candidate built from a dirty tree cannot be reproduced or rolled back.

| # | Step | Command | Pass criterion | Artifact |
|---|---|---|---|---|
| 1 | Workspace tests | `pwsh -File tools/test-workspace.ps1` | exit 0; `summary.csv` shows 0 failed and 0 `TIMEOUT` (it runs the same tests as `cargo test --workspace`, one package at a time) | `%TEMP%\ferrous-workspace-sweep\summary.csv` + per-package logs |
| 2 | Lints | `cargo clippy --workspace --all-targets -- -D warnings` | exit 0, zero warnings | terminal log |
| 3 | Formatting | `cargo fmt --all -- --check` | exit 0 | terminal log |
| 4 | Staged FFI DLLs + FFmpeg | see the fifteen-crate build below | all fifteen DLLs newer than the sources in `target\release`; `ffmpeg.exe` present from the pinned build | `target\release\*.dll`, staged `ffmpeg.exe` |
| 4a | Payload list parity | `pwsh -NoProfile -File tools/check-payload-parity.ps1` | exit 0 and the summary reads `manifest : 52 files, 15 FFI DLLs, 13 licences` / `derived : installer guard current, cmake 15/15, ci crates 15/15` | terminal log |
| 4b | Pipeline budget | `pwsh -File tools/pipeline-budget.ps1` | exit 0 against `tools\pipeline-budget-baseline.json`; all six scenes measured (`light, heavy, 4k, static, filters, encode`); exit 2 is a regression | terminal log; optional `-Csv` rows |
| 5 | Payload + zip | `pwsh -File tools/package-qt.ps1` | staging summary printed, payload audit passes (`files`, `DLLs`, `licences`, no undeclared DLL, imports resolved), staged `ffmpeg -version` matches the pin, built-in 6 s launch passes, zip written | `target\qt-package\` |
| 6 | Installer | `ISCC /DAppVersion=<version> installer/FerrousQt.iss` | `Successful compile`; the generated guard (`installer/payload.files.iss`, from the manifest) did not throw | `target\qt-package\FerrousStudio-Qt-<version>-Setup.exe` |
| 7 | Hardware report | `pwsh -File tools/hardware-report.ps1` | verdict read and `ATTENTION:` list resolved (see note) | `%TEMP%\hardware-report-<host>-<date>.md`/`.json` |
| 8 | A/V soak | `pwsh -File tools/soak-av.ps1 -Shell qt -Exe target\qt-package\FerrousStudio-Qt\ferrous_qt.exe -Minutes 30` | report: duration within 2 s, \|video−audio\| < 0.5 s, missing frames < 0.1 % (Qt defaults; records, does not stream) | `<output>.mkv.report.txt` |
| 9 | Validation day | blocks 1–8 of `VALIDATION.md` | no block failed; a skip is recorded, not counted | diagnostics zip, screenshots, CSVs |
| 10 | Qt CI | Actions → **Qt shell packaging** → Run workflow | `qt-deploy-check` passed and the job is green (GPU-less allowances below) | `ferrous-qt-package-win64` (7 days) |
| 11 | Hashes | `Get-ChildItem target\qt-package -File` + `Get-FileHash` (see §3) | `SHA256SUMS` lists zip and Setup with lowercase hex | `target\qt-package\SHA256SUMS` |

### Step 4: the fifteen staged DLLs and `ffmpeg.exe`

`installer/payload.manifest.json` lists every one of these; `package-qt.ps1`
stages the manifest and the audit checks the staged process loaded each FFI DLL
from the staged folder. The same fifteen names are copied next to the development
exe by `ui-qt/CMakeLists.txt` (checked for drift by
`tools/check-payload-parity.ps1`) and guarded at compile time by the generated
`installer/payload.files.iss`. Build the exact set, `--locked`, in one invocation
(this is the CI command):

```powershell
cargo build --release --locked `
  -p ferrous-ffi -p ferrous-tiktok-ffi -p ferrous-vst3-ffi `
  -p ferrous-autotune-ffi -p ferrous-config-ffi -p ferrous-obsimport-ffi `
  -p ferrous-preflight-ffi -p ferrous-diagnostics-ffi `
  -p ferrous-filters-ffi -p ferrous-multiview-ffi `
  -p ferrous-migrate-ffi -p ferrous-vertical-ffi `
  -p ferrous-hotkeys-ffi -p ferrous-remote-ffi -p ferrous-remote-dispatch-ffi
```

`cargo build --release -p ferrous-ffi` alone is **not** enough: the shell loads fourteen feature
bridges beside it (`ferrous_ffi.dll` plus fourteen), and packaging fails by name if one is missing.

`ffmpeg.exe` is not a crate. `package-qt.ps1` resolves it (`-FfmpegPath`, `FFMPEG_BIN`,
`dist\ffmpeg.exe`, then `PATH`), stages it beside `ferrous_qt.exe`, stages the GPL text as
`licenses/ffmpeg-LICENSE.txt` (required; no longer a warning), stages the source offer as
`licenses/FFmpeg-SOURCE.txt`, asserts the binary and runs the staged copy with `-version`. It is
there because the owner accepted option A ([FFMPEG-STRATEGY.md](FFMPEG-STRATEGY.md)); without it a
clean machine can record nothing.

### Step 4a: payload list parity and the payload audit

The payload list has one source of truth: `installer/payload.manifest.json`
(52 files: the shell, fifteen FFI DLLs, the virtual camera, the OBS host,
WebView2Loader, KDDockWidgets, FFmpeg, the KDDW QML module, the browser page, the
test VST3 bundle, the Qt runtime/QML anchors and every licence text).

`tools/check-payload-parity.ps1` loads the manifest, maps its `ffiCrates` to DLL
names, and fails (exit 1, 2 on a parse error) when:

- `installer/payload.files.iss` — the installer's generated compile-time guard —
  differs from the manifest (fix: `pwsh -File tools/update-payload-files.ps1`);
- the fifteen FFI copy destinations in `ui-qt/CMakeLists.txt` disagree;
- the `-p` crate lists in `.github/workflows/qt.yml` disagree;
- `tools/package-qt.ps1` stops reading the manifest or reintroduces a hard-coded
  FFI assertion list;
- `installer/FerrousQt.iss` reintroduces hand-written `FileExists` guards.

It warns (does not fail) that the workflow's two snapshot `$required` arrays omit
`ferrous_vcam.dll`, `ferrous-obs-host.exe` and `ffmpeg.exe`; those arrays are
outside this task's file set and `check-payload.ps1` covers the real payload. CI
runs the parity script immediately after checkout.

`tools/package-qt.ps1` calls `tools/check-payload.ps1` after windeployqt and
before the zip. The audit fails a payload that has a missing manifest file, a
`*.pdb`/`*.lib`/`*.exp`/`*.ilk`, a DLL that is neither in the manifest nor an
allowed Qt/SDK file, an import that is neither beside the shell nor in
`System32`, a GPL-only Qt module, or a missing/truncated licence text. Run it
alone on an existing payload:

```powershell
pwsh -File tools/check-payload.ps1 -PayloadDir target\qt-package\FerrousStudio-Qt
```

It prints the file count, total size, every DLL, and what the installer would
register (`ferrous_vcam.dll -> regsvr32`, machine-wide).

### Step 4b: pipeline budget

`tools/pipeline-budget.ps1` runs `render_bench` for the six scenes (`light`, `heavy`, `4k`,
`static`, `filters`, `encode`) and compares work, compose GPU, passes, copies and readbacks with
`tools/pipeline-budget-baseline.json`. The baseline is machine-specific: regenerate it with
`-Update` only after a GPU, driver, OS/power or bench-scene change, never to hide a regression.
`-DryRun` validates the configuration without touching the GPU. `GPU-BUDGET.md` is binding: a
performance claim in the release note needs a clean run here (or the measured before/after in §8.6).

### Step 5: packaging notes

- `-SkipBuild` reuses an existing `ui-qt\build`; use it only if that build is from the frozen
  commit.
- The script refuses an output directory inside `dist/`, `dist-redist/` or `release/`. Leave the
  default `-OutputDir target\qt-package`.
- Read `target\qt-package\verify\launch-summary.txt`: it must show `kddockwidgets-qt62.dll`,
  `ferrous_ffi.dll` and the fourteen feature DLLs loaded from the **staged** folder. On this
  development machine the compile-time fallback `D:/build/kddw` can also satisfy the QML module; a
  clean machine has no fallback.
- The packaging log must contain the payload audit summary: file count, total size, DLL count,
  `install : ferrous_vcam.dll -> regsvr32 (installer, machine-wide)`, the licence count and
  `payload check passed`. A measured 6.8.3 payload is **1439 files / 377.5 MB / 105 DLLs /
  13 licences**; the zip is 163.6 MB and the installer 115.3 MB.
- The payload now ships **`ffmpeg.exe`** beside `ferrous_qt.exe` (option A accepted 2026-12-04;
  [FFMPEG-STRATEGY.md](FFMPEG-STRATEGY.md)). The binary is 165.0 MiB.
  `ffprobe.exe` is not shipped. The discovery gap is **fixed** (`2ff262c`): pre-flight runs at
  launch, a banner names the problem, and Record/Stream/Replay are refused before queueing, so a
  missing or quarantined binary never reaches `STARTING`.

### Step 5a: the bundled FFmpeg

Run this against the staged payload after `package-qt.ps1`:

```powershell
& target\qt-package\FerrousStudio-Qt\ffmpeg.exe -version | Select-Object -First 1
Get-FileHash target\qt-package\FerrousStudio-Qt\ffmpeg.exe -Algorithm SHA256
Test-Path target\qt-package\FerrousStudio-Qt\licenses\ffmpeg-LICENSE.txt
```

- Pass: the first line names the pinned build, `N-129398-gbfce5ca571` (CI downloads
  `ffmpeg-N-129398-gbfce5ca571-win64-gpl.zip` and checks the asset zip's pinned SHA-256), and
  `licenses/ffmpeg-LICENSE.txt` exists.
- Also record the exe hash. The measured pinned `ffmpeg.exe` is
  `2b2e9be5267f086cbf3922d2aba9e53c116515d915b4f9f0af395feadedf67de`; the CI `4908ee18…` value is
  the asset zip, not the exe. A mismatch means a different build got staged (the script falls back
  to `dist\ffmpeg.exe` and then `PATH`, and warns when it uses `PATH`).
- `licenses/ffmpeg-LICENSE.txt` is required now (`package-qt.ps1` fails without a GPL text), so
  this check is a confirmation, not the only blocker. `ffprobe.exe` is not staged and is not needed
  at runtime.

### Step 6: the installer and its defaults

`installer/FerrousQt.iss` is `PrivilegesRequired=lowest`, so a normal run installs **per user** to
`%LOCALAPPDATA%\Programs\Ferrous Studio Qt Preview` with no elevation and no `Program Files`
assumption. `/ALLUSERS` overrides that, elevates, and installs under `Program Files`; only that mode
can run the optional VC++ redistributable task during setup. A per-user install leaves the
redistributable in `{app}\redist` and says so on the Ready page. The installer refuses to start
while either shell is running, and the uninstaller applies the same guard. Its compile-time guard
is generated from `installer/payload.manifest.json` into `installer/payload.files.iss`; it refuses
a payload missing any manifest file, with the missing name in the `#error` message (measured exit
code 2). The exact install, uninstall and silent-mode steps are
in `QT-INSTALLER.md` (removed with the Qt shell). The last recorded compile was local and the installer was
**not run** (`QT-INSTALLER.md`); clean-VM install, uninstall and coexistence are the §5.2 checks,
not a claim made here.

### Step 7: reading the hardware report

The script is read-only and **exits 0 even when a check fails**. The verdict is the
`## 8. Verdict` table (`ok` / `ATTENTION` per row) plus the `ATTENTION:` list.

- Required: `FFmpeg found`, `Log present`, `Packaged executable`, and `NVENC available` if the
  beta claims hardware encoding. With the bundled build the report should find `ffmpeg.exe` beside
  the exe; a failure here means the binary is missing or quarantined, which is the remaining KI-15
  gap (it only surfaces after Start), not a licence to claim FFmpeg works.
- Informational and allowed to fail: `HDR present`, `Mixed DPI`, `Refresh >= 144 Hz`. A no to any
  of them removes a validation block; record which block is now unmeasurable.
- The report is also the record of the exe/DLL hashes and the `FERROUS_*` flags for the day.

### Step 8: the soak, and its limits

`tools/soak-av.ps1` supports the Qt shell: `-Shell qt` is auto-detected when the exe name contains
`ferrous_qt`. It launches the shell, starts and stops recording through the shell's global
`toggle_recording` hotkey (registered by `ferrous-hotkeys-ffi`), then probes the file with
`ffprobe`. Run it against the packaged build:

```powershell
pwsh -File tools/soak-av.ps1 -Shell qt `
  -Exe target\qt-package\FerrousStudio-Qt\ferrous_qt.exe -Minutes 30
```

What it does and does not cover:

- It reads no user profile. The soak points `FERROUS_QT_PROFILE_DIR` at a fresh temp store, so the
  shell starts from the compiled defaults (1920x1080@60, libx264, MKV, the Videos folder) and the run
  measures those defaults, not the operator's Settings. `-RecordFolder` only tells the script where to
  poll.
- `ffprobe` is not in the payload; the soak finds it on `PATH` or in `dist\`. Only `ffmpeg.exe` is
  bundled.
- The packaged payload now carries `ffmpeg.exe` beside the exe, so this run uses the bundled
  encoder. A dev build pointed at by `-Exe` (for example `ui-qt\build\ferrous_qt.exe`) does not,
  and still needs an FFmpeg on `PATH` or a Settings path.
- It **records**; it does not start a stream. The stream half of validation block 8 stays manual:
  start the stream from the Controls card, leave it and the recording running for the window, stop
  both, and wait for both chips to reach `IDLE`.
- The hotkey must be free. A `RegisterHotKey` conflict fails the start; the script stops with the
  shell's hotkey line instead of reporting a pass. `-SelfTest` checks the exe, the chord,
  `ferrous_ffi.dll`, `ferrous_hotkeys_ffi.dll` and the record folder before launching.
- `-Minutes` is the duration flag (there is no `-Seconds`); the default is 30.

Pass: the report shows the file duration within 2 s of the measured window, |video−audio| < 0.5 s,
and missing frames < 0.1 %. Record the report as the automated soak; the stream half is the manual
note above. A skip is not a pass.

### Step 9: validation day

One session at the PC, against the **packaged** build, exe SHA-256 recorded. The full procedure is
`VALIDATION.md` after "Beta hardware validation day (Qt shell)". Summary of the pass lines:

| Block | Pass criterion | Evidence |
|---|---|---|
| 1. Launch and idle (10 min) | startup marks inside `STARTUP-UI-BUDGET.md`; no `ERROR`; idle returns after the pointer stops | `tools/gpu-probe.ps1 -Launch` CSV in `%TEMP%`, startup log |
| 2. Preview and layout (5 min) | preview near 60 fps, no stall over 100 ms, no lost preview after float/re-dock, zero QML warnings | screenshots, `launch-stderr.log` |
| 3. Stream + record in-game (10 min) | 60 fps both outputs, one encoder group, zero encoder drops, recording plays end to end | Stats/Performance numbers, recording |
| 4. Capture paths | recovery within 5 s, output keeps advancing, placeholder appears if it does not | per-path notes |
| 5. Display and DPI changes | no crash or hang; HDR output is a finding, not a regression | screenshots |
| 6. Sleep/wake and device loss | no crash or hang; M2 is absent, so record exactly what happens | notes, log |
| 7. Plugin host kill (M1) | last frame holds up to 5 s, new host within 5 s, outputs keep advancing, no orphan hosts | event log |
| 8. Soak (30 min) | Qt soak recording passes the report thresholds; the stream half is the manual run above | report, numbers, recording |

A skip is not a pass; the release note must name the block that could not be run and why.

### Step 10: the CI run

`gh workflow run "Qt shell packaging"` (or the Actions tab). After checkout the job runs
`tools/check-payload-parity.ps1`, restores the pinned FFmpeg action (`FFMPEG_TAG`, `ASSET`,
`SHA256`), builds the same fifteen DLLs, runs their suites on `--profile ci-test`, builds `ui-qt`,
stages, runs `--verify` and, when that left its layout fixture, `--verify-restore`, and uploads
`ferrous-qt-package-win64` for 7 days. It does not compile the installer.

- Fails on a payload-parity drift, a missing payload file or a GPL-only Qt module: that is a real
  failure.
- On a GPU-less runner, `PACKAGE_LAUNCH_FAILED=1`, a skipped `--verify` or a software-renderer
  smoke pass are expected and do not fail the job. Do not read a skipped verify as visual evidence.
- CI never signs, tags or publishes. It cannot test hardware capture, encoders, real plugins,
  pointer dragging or performance. Validation day covers that.

## 3. Versioning and artifacts

### 3.1 Version knobs

| What | Where | Effect |
|---|---|---|
| Workspace version | `Cargo.toml` `[workspace.package] version` | portable zip name (`FerrousStudio-Qt-<version>-win64.zip`); `package-qt.ps1` reads it |
| Installer version | `ISCC /DAppVersion=<version>` | Setup name, Add/Remove display name; defaults to the hard-coded `1.1.6` in `installer/FerrousQt.iss` if omitted |
| Qt shell project version | `ui-qt/CMakeLists.txt` `project(ferrous_qt VERSION 0.2.0)` | internal only; no artifact name |
| Git tag | `v<version>` | must equal `Cargo.toml`; the **egui** release job uses it |

Two rules:

1. The zip name and the Setup name must carry the same version. Bump `Cargo.toml` first
   (`python tools/release.py prepare X.Y.Z` does the workspace version, `CHANGELOG.md` and
   `docs/RELEASE_NOTES.md`), then pass `/DAppVersion=X.Y.Z` to ISCC.
2. **Do not push a tag to publish the beta.** Tag `v*` triggers `Windows build`, whose release job
   publishes `release/*` — the egui `FerrousStudio-<version>-Setup.exe` and portable zip — from
   `docs/RELEASE_NOTES.md`. A beta tag would publish the wrong product with the wrong notes.

`release.py prepare` is the egui release tool; using it for a Qt beta also edits the egui release
notes and installer references. Decide the version scheme before the RC (§8).

### 3.2 Artifacts

| Artifact | Produced by | Lands in |
|---|---|---|
| Runnable folder `FerrousStudio-Qt\` | `tools/package-qt.ps1` | `target\qt-package\FerrousStudio-Qt\` |
| Portable zip `FerrousStudio-Qt-<version>-win64.zip` | same | `target\qt-package\` |
| Setup `FerrousStudio-Qt-<version>-Setup.exe` | `ISCC ... installer/FerrousQt.iss` | `target\qt-package\` |
| Bundled FFmpeg | `tools/package-qt.ps1` (pinned build) | `target\qt-package\FerrousStudio-Qt\ffmpeg.exe`, `licenses\ffmpeg-LICENSE.txt` |
| Launch evidence | packaging smoke test | `target\qt-package\verify\launch-summary.txt`, `launch-stderr.log` |
| Payload list + audit | `installer/payload.manifest.json`, `tools/check-payload.ps1` | in the tree; audit output in the packaging log |
| Deploy log | `windeployqt` | `target\qt-package\windeployqt.log` |
| Scripted evidence (`--verify`) | optional local run, always in CI | `target\qt-package\verify\shell\` (screenshots, layout fixtures, logs) |
| CI package + evidence | `Qt shell packaging` workflow | Actions artifact `ferrous-qt-package-win64`, 7 days |
| Hashes | manual (below) | `target\qt-package\SHA256SUMS` |
| Hardware report | step 7 | `%TEMP%\hardware-report-<host>-<date>.md`, `.json` |
| Soak report / capture CSV | `soak-av.ps1`, `capture-matrix.ps1` | `%TEMP%` |
| Diagnostics bundle | View → *Save diagnostics…* | `%USERPROFILE%\Documents\Ferrous Studio\Diagnostics` |

`target/` is git-ignored. Nothing here is committed, and `package-qt.ps1` never writes `dist/`,
`dist-redist/` or `release/`.

Hashes, in the same format as the egui `SHA256SUMS` (lowercase hex, two spaces, name):

```powershell
Get-ChildItem target\qt-package -File |
  Where-Object { $_.Extension -in '.zip', '.exe' } |
  ForEach-Object { "{0}  {1}" -f (Get-FileHash $_.FullName -Algorithm SHA256).Hash.ToLower(), $_.Name } |
  Set-Content target\qt-package\SHA256SUMS
Get-FileHash target\qt-package\FerrousStudio-Qt\ferrous_qt.exe -Algorithm SHA256
```

The second hash is the one the validation-day evidence and the release note quote.

### 3.3 Where a beta is stored, and what is blocked

There is **no Qt publish path**: no workflow uploads the Qt zip or Setup to a release, no CI job
compiles the installer, and the only tag-driven release job publishes the egui artifacts. Today the
Qt artifacts exist only under `target\qt-package\` (local) and as the 7-day CI artifact.

Until that path exists, the distribution decision is manual and explicit: which host, which folder,
who uploads, and who holds the hashes. Blocked item: **"publish the beta" has no automation.**

Never without the owner's written approval:

- tag or push a `v*` tag for a Qt build;
- upload the zip, Setup or hashes anywhere public (releases, website, Discord, winget);
- sign for distribution or add a CI signing step. Local self-signing is decided and implemented
  (`tools/ferrous-sign.ps1`, §4, `PRODUCT-DECISIONS.md` #1); it authorises no upload and does not
  remove SmartScreen;
- edit or replace the previous build's artifacts in place;
- touch `release/` or `dist/` from the Qt packaging step.

## 4. Signing and SmartScreen

**Superseded 2026-12-07.** The owner accepted **self-signing** (`PRODUCT-DECISIONS.md` #1,
[`SIGNING.md`](../SIGNING.md)): `tools/ferrous-sign.ps1` signs the staged payload and Setup with a
self-signed certificate held outside the repository. The build still has no CA reputation, so
SmartScreen still warns on a clean machine and the published SHA-256 is still the tester's check. What
changed is that a tampered file is detectable and testers can opt into a publisher name. This does not
authorise publication (`PRODUCT-DECISIONS.md` #2). §4.2 is the one-path swap to a CA certificate.

**Decided: the preview is self-signed.** The certificate is created by
`tools/ferrous-sign.ps1 New-Cert` and lives outside the repository; `pwsh -File
tools/package-qt.ps1 -Sign` signs the staged exe/FFI DLLs/virtual-camera DLL/OBS host before the zip,
and `pwsh -File tools/ferrous-sign.ps1 Sign -SetupOnly` signs the Setup after ISCC. Nothing signs in
CI (`qt.yml` has `contents: read`), `installer/FerrousQt.iss` still only installs, and no PFX, PVK or
CER is in the tree.

The consequence is expected and must be stated to testers: on a clean machine SmartScreen warns on
first run and Properties shows "Unknown publisher". Trusting the published `.cer` makes the signature
read `Valid` and shows `CN=Ferrous Studio (Kelbo Live)`, but **does not remove SmartScreen**; a
self-signed certificate has no reputation. The published SHA-256 remains the check that works
everywhere. Do not disable SmartScreen, add folder exclusions, or tell testers to; the warning is
correct for this build.

### 4.1 Self-signed preview - what the tester still gets

- [ ] Publish SHA-256 for the installer, the portable zip, `ferrous_qt.exe`, the `.cer` and the
      bundled `ffmpeg.exe` (third-party GPLv3; it stays unsigned and its own hash is published).
- [ ] Put the exact file names and hashes in the release note, next to one line saying the build is
      **self-signed**: tamper evidence and a publisher name once the certificate is trusted, but
      **SmartScreen still warns on a clean machine**.
- [ ] Tell testers how to proceed safely: download from the published URL, compare the hash,
      **More info -> Run anyway**; never disable SmartScreen or add an exclusion. Optionally trust
      the published `.cer` (`SIGNING.md`), which makes Properties read `Valid` and show
      `CN=Ferrous Studio (Kelbo Live)`; it does not remove the SmartScreen warning.
- [ ] Keep `KNOWN-ISSUES.md` KI-25 in the tester notes; it describes the warning and the trust step.

### 4.2 CA certificate later (the one-path swap)

Self-signing is in place (`SIGNING.md`). If an OV/EV CA certificate is acquired, only the signing
certificate changes: import its PFX (or a hardware-token CSP certificate) into `CurrentUser\My`, then
pass its thumbprint (`ferrous-sign.ps1 -Thumbprint`, `package-qt.ps1 -SignThumbprint`) and every
command below stays the same. No CA account, no code change.

- [ ] Record the certificate subject as `<CERT_SUBJECT>`, its SHA-1 thumbprint `<THUMBPRINT>`, the
      timestamp server `<TIMESTAMP_URL>`, and the expiry date. Prefer a hardware token or a managed
      signing service; keep the key off the build machine's disk.
- [ ] Sign the payload **before** compiling the installer, so the copies inside Setup are signed:
      the exe and all fifteen `ferrous*_ffi.dll` files. Leave Qt, KDDockWidgets and
      `WebView2Loader.dll` alone. `ffmpeg.exe` stays unsigned: it is a third-party GPLv3 binary,
      signing it would not make it first-party.
      ```powershell
      pwsh -File tools/package-qt.ps1 -SkipBuild -Sign -SignThumbprint <THUMBPRINT>
      ```
- [ ] The zip is built by that run, after signing; confirm the exe inside it verifies.
- [ ] Compile the installer, then sign it (after ISCC, never inside it):
      ```powershell
      pwsh -File tools/ferrous-sign.ps1 Sign -SetupOnly -Thumbprint <THUMBPRINT>
      ```
- [ ] Do **not** sign the zip; publish its SHA-256 and the hashes of the signed exe (and of
      `ffmpeg.exe`, signed or not) instead.
- [ ] Leave Qt and KDDockWidgets DLLs as shipped. Never hash-lock, anti-tamper or block replacing
      them — that breaks the LGPLv3 obligation (`QT-LICENSING.md` §5).
- [ ] Verify every signed file:
      ```powershell
      signtool verify /pa /v target\qt-package\FerrousStudio-Qt\ferrous_qt.exe
      signtool verify /pa /v target\qt-package\FerrousStudio-Qt\ffmpeg.exe   # only if signed
      signtool verify /pa /v target\qt-package\FerrousStudio-Qt-<version>-Setup.exe
      ```
      Pass: `Successfully verified` and a timestamp is shown. Repeat on a clean machine after
      installing from Setup.
- [ ] Recompute `SHA256SUMS` **after** signing and record the new hashes in the release note.
- [ ] Record in the note which certificate subject signed the build and when it expires.

### 4.2 If SmartScreen still warns

A new certificate has no reputation, so warnings are expected even with a valid signature. Tell
users, in plain words:

> Windows may show "Windows protected your PC" because this build is new. Choose **More info →
> Run anyway** only if the SHA-256 of the file matches the one published with the download. The
> publisher name should read `<CERT_SUBJECT>`. If it says "Unknown publisher", or the hash does not
> match, do not run it — download again or report it.

Also: keep the download on HTTPS, publish the hash next to the link, and expect reputation to build
over weeks. Never tell users to disable SmartScreen or add an exclusion.

## 5. Release candidate → final

### 5.1 The freeze rule

The RC is a **commit**, not a folder. After it is cut:

- only these may change: a blocker fix (with its own commit and a re-run of §2 steps 1–6,
  including 4a payload parity, 4b pipeline budget and 5a bundled FFmpeg), documentation that is
  wrong about the build, the version string, and the hashes;
- no dependency bumps, no Qt/KDDW/WebView2 version changes, no refactors, no new panels, no
  performance work, no doc restructuring;
- every artifact is rebuilt from the frozen commit and re-hashed; a previously built zip is never
  "the same" after a rebuild;
- the validation-day evidence names the commit and the exe SHA-256 it was run against.

If the freeze cannot hold, cut a new RC and re-run the checklist. Do not patch the binaries.

### 5.2 Go / no-go

All must be yes. The owner signs this list before anything is uploaded.

- [ ] Tree clean at the frozen commit; every artifact built from it.
- [ ] Steps 1–6 green, including 4a payload parity and 4b pipeline budget (six scenes); the
      installer compiled from the final payload.
- [ ] Hardware report read; every `ATTENTION` either fixed or written down as a known limit.
- [ ] Validation day: blocks 1–7 no failures, block 8's recording half passed by the Qt soak and its
      stream half run manually (or the skip recorded).
- [ ] Qt CI green with payload parity and `qt-deploy-check` passed.
- [ ] Install / launch / uninstall on a clean VM, **per user by default** (no elevation,
      `%LOCALAPPDATA%\Programs\...`; repeat with `/ALLUSERS` for the all-users path): shortcuts,
      Add/Remove entry, running guard, defaults keep user data, `/CLEAN=1` removes only the listed
      paths, recordings untouched. The full acceptance script is in `QT-INSTALLER.md`.
- [ ] Coexistence: install both shells, run both, uninstall each; the other still works.
- [ ] `SHA256SUMS` matches the uploaded files; the note quotes the same hashes.
- [ ] Licence payload present: `licenses/` (Qt LGPL/GPL, KDDW, `ffmpeg-LICENSE.txt`),
      `THIRD-PARTY-NOTICES.md`, `LICENSE`; no GPL-only Qt module staged; corresponding source /
      source offer decided, including the FFmpeg GPL source offer.
- [ ] §6 blurb reviewed; its limits match §1.2 and `KNOWN-ISSUES.md`, and no bullet claims a §1.2
      item.
- [ ] Bundled FFmpeg verified (Step 5a): staged `ffmpeg -version` names
      `N-129398-gbfce5ca571`, its SHA-256 is recorded, and `licenses/ffmpeg-LICENSE.txt` is
      present. The signing choice for `ffmpeg.exe` is recorded (§4.1). The launch/Start gap is still
      listed as KI-15, not claimed fixed.
- [ ] Signing decision recorded: **self-signed** (`SIGNING.md`); the certificate thumbprint, expiry
      and the SmartScreen warning text (still shown on a clean machine) are in the release note (§4.2).
- [ ] Rollback artifacts from the previous build kept and hashed.
- [ ] Owner approval recorded for the exact file list being published.

### 5.3 Rollback

Keep the previous zip, Setup and `SHA256SUMS` **byte-for-byte** before uploading anything new.
Then, if the new build must be withdrawn:

1. Stop offering the new files: remove or unpin the link, and mark the release note withdrawn with
   the reason and the exe hash. Do not delete the artifacts; they are the evidence.
2. Restore the previous zip and Setup as the offered download, with their original `SHA256SUMS`.
3. For installed users, tell them to uninstall **Ferrous Studio Qt Preview** (keep user data unless
   it is known to be corrupt), then run the previous `Setup.exe`. Do not copy an old `ferrous_qt.exe`
   into a new payload folder: the DLL set and QML modules must match.
4. If the bad build wrote a layout the previous build refuses, delete or rename
   `%APPDATA%\Ferrous\Ferrous Studio Qt Shell\dock-layout.json`; **Reset** then restores the
   default, and nothing else is lost.
5. Portable users replace the extracted folder with the previous zip — never merge two payloads.
6. Record: build hash, commit, what broke, who was told, and when.

### 5.4 Support bundle from a bad build

Ask for all of these in one message, not a screenshot:

- **View → Save diagnostics…** output (`diagnostics-YYYYMMDD-HHMMSS.zip`). It contains redacted
  settings/state, the env allow-list, a manifest and the engine log tail (`logs\<name>.tail.txt`,
  since `6bcce9b`). It never uploads; ask the user to attach it.
- The engine log and rotations: `%LOCALAPPDATA%\Ferrous\logs\ferrous-studio.log`, `.1.log`,
  `.2.log`, `.3.log`.
- Crash files if present: `%APPDATA%\Ferrous Studio\native-crash.txt` and `crash-*.txt`.
- Version, exe SHA-256 and commit, Windows build, GPU and driver, display mode/DPI, audio devices,
  whether an injector (Discord/Steam/RTSS) was running.
- For install failures, the installer log: run Setup with `/LOG="%TEMP%\ferrous-qt-install.log"`.
- The recording that misbehaved, only if it does not contain anything private.

## 6. Communications

Non-marketing, editable. Keep it short, say what is real, and name what is missing before users
find it. Replace `<version>`, `<date>` and the link.

> **Ferrous Studio Qt preview — `<version>` (`<date>`)**
>
> This is the first beta of the new Qt interface. It runs the same capture, compositing and
> encoding engine as the 1.1.x app, with a dockable workspace, a real engine preview, working
> record/stream/replay/virtual-camera controls, a mixer, a generated Settings window, filters,
> VST3 editing, a browser dock, TikTok LIVE, and setup/pre-flight/diagnostics dialogs.
>
> It is a preview, not a replacement. Keep 1.1.x for anything you need to keep.
>
> **Known limits in this build**
> - Scenes and engine settings persist in the shell's own profile (`%APPDATA%\Ferrous\Ferrous Studio
>   Qt Shell`), saved 1 s after a settings apply and 2 s after a collection edit, with the previous
>   file kept as `.bak`. Mixer solo/master and a live device switch remain runtime-only.
> - The first run can import settings and the scene collection from the old app. The old dock
>   layout is listed but not applied, so the Qt workspace stays as it was.
> - Add Source lists the engine's full catalog (18 kinds on Windows) with monitor/window/camera/
>   process/plugin/URL/sender pickers; the Properties body still edits transform fields only.
> - The preview is directly editable on both canvases (drag with snapping, eight resize handles,
>   rotate and crop); Properties still edits the same transform numerically.
> - The vertical canvas has a live shared-ring preview and vertical stream destinations; its size
>   comes from Settings → Video, and there is no vertical-first workspace or TikTok RTMP go-live.
> - VST3 plugins are hosted and editable, but no audio is routed through them.
> - Multiview and projectors are configuration and preview only; there is no multiview output.
> - No templates, scene doctor, loudness advice, watchdog incidents, stream-key validation,
>   automation, chat rules or update check. The libraries exist; the panels do not.
> - HDR and 10-bit are out of scope. Everything is SDR 8-bit.
> - A GPU reset or driver update is recovered automatically (the compositor rebuilds and outputs
>   restart); after repeated losses the engine falls back to the CPU compositor until restart.
> - FFmpeg ships with this build (a pinned GPL build; `ffprobe` is not included). If the binary is
>   missing or quarantined, a startup banner names it and Record/Stream/Replay are refused before
>   queueing; View → Pre-flight checks shows the resolved path and version.
> - The dock library cannot reorder tabs or use side bars, and a floating dock has its own scene
>   graph.
> - Global hotkeys cannot implement key-up, so a Soundboard Hold pad fires once; remote control is
>   plain `ws://` without Studio Mode; the Soundboard plays no audio.
> - Windows may warn on first run because the build is new; check the published SHA-256 before
>   running it.
>
> Report a problem with **View → Save diagnostics…** and attach the zip. Never post a stream key.
> The known-issues page names each limit and how to work around it; quote its ID when you report.

Point testers at [KNOWN-ISSUES.md](qt/KNOWN-ISSUES.md): it is the page they read and quote (`F-01`,
`KI-15`, …), and §5 there is the hotfix rule below. Keep the note and that page in step: if a limit
changes there, change it here in the same commit, and never add a capability that is not in §1.1.

## 7. Post-release: the first 48 hours

| Check | When | Where | What is normal | What is not |
|---|---|---|---|---|
| Crash and error review | +4 h, +24 h, +48 h | `%LOCALAPPDATA%\Ferrous\logs\ferrous-studio.log` + rotations; `native-crash.txt`, `crash-*.txt` | isolated errors tied to a plugin or a driver | any crash on launch, a repeat crash with the same last log line, a crash after a clean start with the default layout |
| Real-stream health (watchdog substitute) | after each report | user's Stats/Performance numbers and the log's `perf:`/`pipe/frame` lines | fps near target, zero encoder drops, no reconnect beyond a network blip | fps below 90 % of target for 3 s, more than 5 encoder drops/min, repeated GPU stalls, render overrun, unexplained `skipped_frames` |
| A/V and recording integrity | first reports | recordings + `ffprobe` numbers | duration matches the session, A/V delta < 0.5 s, missing frames < 0.1 % | a file that does not finalise after `IDLE`, missing audio, drift beyond the threshold |
| Install / uninstall | first 20 reports | user reports, installer log | SmartScreen "More info → Run anyway"; a WebView2 notice; a VC++ redistributable note (per-user) or task (all-users) on a clean Win10 | setup refuses with files missing, uninstall deletes anything outside the published list, recordings or classic-app data lost, uninstall leaves the app registered |
| Licence / payload | +48 h | packaged folder on a user machine | `licenses/` (including `ffmpeg-LICENSE.txt`), notices and `LICENSE` present | missing licence text, a GPL-only Qt module, an FFmpeg section or source offer missing from the notices, a Qt DLL replaced by policy rather than by the user |

**Force a hotfix** (same branch, same checklist, new version, no new features) for any of:

- data loss: a recording, screenshot, sound or user file removed by install/uninstall, or a
  recording that reports `IDLE` but is not finalised;
- a secret exposed: stream key, token or password in the UI, a log, a diagnostics bundle or a crash
  dialog;
- a crash on launch for a common configuration, a crash loop, or a hang that needs Task Manager;
- the installer or uninstaller damaging the classic egui install or its data;
- a security issue, or a payload that fails signature/hash verification;
- A/V drift or missing frames beyond the soak thresholds on ordinary hardware.

Do **not** hotfix: cosmetic docking, a missing post-beta panel, KDDW tab order or side bars, a
missing per-source cost, or any §1.2 item. Document those and keep the version stable.

This is the same rule as [KNOWN-ISSUES.md](qt/KNOWN-ISSUES.md) §5, which is the tester-facing copy; if
the two disagree, fix both in the same commit. A report that matches a fixed row in
`KNOWN-ISSUES.md` §1 is a retest request on the current build, not a hotfix.

## 8. Decisions the owner must make before an RC

**Answered 2026-12-07:** items 1 (version), 2 (publish path) and 3 (certificate) are recorded in
[`PRODUCT-DECISIONS.md`](qt/PRODUCT-DECISIONS.md) as #3, #2 and #1. Item 4 was decided 2026-12-04. Items
5 (freeze commit) and 7 (licence source offer) are still open and are still the owner's.

1. **Version scheme.** The workspace version is currently 1.1.6 and is shared with the egui
   release; it also names the zip. Tagging it publishes the egui build, not this one. Does the beta
   carry its own version, and does `release.py prepare` run for it (it edits the egui release notes
   too)?
2. **Publish path.** There is none for Qt (§3.3). Decide the host, the folder, who uploads, and
   whether a Qt release workflow is written before the beta or the upload stays manual.
3. **Certificate - answered 2026-12-07: self-signed** (§4, `PRODUCT-DECISIONS.md` #1). A CA
   certificate is a one-path swap later; until then the download page says "self-signed, SmartScreen
   warns on a clean machine, compare the SHA-256".
4. **FFmpeg — decided; one open sub-choice.** The owner accepted option A on 2026-12-04: bundle
   the pinned `ffmpeg.exe` from [FFMPEG-STRATEGY.md](FFMPEG-STRATEGY.md). Packaging, the installer
   guard, the licence staging and the parity check implement it; the binary is 165.0 MiB, the zip
   98.5 to 161.5 MB and the installer 61.2 to 114.2 MB (actual). The separate discovery gap is
   **fixed** (`2ff262c`): pre-flight runs at launch and Start is refused with the message, so a
   missing or quarantined binary never reaches `STARTING` (`FFMPEG-STRATEGY.md` 4). The binary
   ships unsigned by decision; publish its SHA-256 (4.1).
5. **Scope of the freeze.** The tree is not clean at the time of writing: it carries uncommitted
   `ui-qt/**` and `crates/**` work from other tasks. Name the commit to ship, decide what lands
   before it, and commit it. Do not ship a half-committed tree.
6. **GPU budget.** `GPU-BUDGET.md` is binding and still lists "needs proof" items; if the release
   note makes any performance claim, it needs a measured before/after from `render_bench`,
   `pipeline-budget.ps1` (the six-scene gate, §2 step 4b) or `gpu-probe.ps1`.
7. **Licence source offer.** Decide the corresponding-source location for this exact tag, Qt pin
   and FFmpeg build before publishing (`QT-LICENSING.md` §5, `FFMPEG_SOURCE.md`), not after a
   request arrives.
