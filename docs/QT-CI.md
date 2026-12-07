# Qt shell CI

`.github/workflows/qt.yml` builds, tests and validates the Qt Quick shell package
on a Windows runner. It is separate from the shipping `Windows build` workflow:
it writes only `target/qt-package/`, never `dist/`, `dist-redist/` or `release/`,
and it publishes no releases or artifacts outside the Actions run.

The job is a packaging and shell-verification check, not a performance or
interaction test. See [What this job cannot test](#what-this-job-cannot-test).

## Trigger

The workflow runs:

- on `workflow_dispatch`; and
- on `pull_request` when a changed file matches:
  `ui-qt/**`; `crates/ferrous-ffi/**`, `crates/ferrous-tiktok/**`,
  `crates/ferrous-tiktok-ffi/**`, `crates/ferrous-vst3/**`,
  `crates/ferrous-vst3-ffi/**`, `crates/ferrous-autotune-ffi/**`,
  `crates/ferrous-config-ffi/**`, `crates/ferrous-obsimport-ffi/**`,
  `crates/ferrous-preflight-ffi/**`, `crates/ferrous-diagnostics-ffi/**`,
  `crates/ferrous-filters-ffi/**`, `crates/ferrous-multiview-ffi/**`,
  `crates/ferrous-migrate-ffi/**`, `crates/ferrous-vertical-ffi/**`,
  `crates/ferrous-hotkeys-ffi/**`, `crates/ferrous-remote-ffi/**`,
  `crates/ferrous-remote-dispatch-ffi/**`;
  `Cargo.toml`; `Cargo.lock`; `.cargo/**`; `tools/package-qt.ps1`;
  `tools/check-payload-parity.ps1`; `installer/FerrousQt.iss`;
  `THIRD-PARTY-NOTICES.md`; `LICENSE`; `.github/workflows/qt.yml`;
  `.github/actions/ffmpeg/**`; or `vendor/**`.

It does not modify or depend on `windows.yml`.

## Runner and pinned versions

| Item | Value |
|---|---|
| Runner | `windows-latest` (same image family as `Windows build`) |
| Qt | `6.8.3`, `win64_msvc2022_64` |
| aqtinstall | `3.3.0` |
| KDDockWidgets | `2.5.1`, QtQuick frontend, QML module ON |
| Rust | `1.100.0`, MSVC toolchain |
| Build | CMake + Ninja, `Release` |
| Rust tests | `--profile ci-test` (the workspace's CI-only fast profile) |

Qt is installed with the restricted archive set `qtbase qtdeclarative qtsvg
d3dcompiler_47 opengl32sw`. `qtdeclarative` supplies QML, Quick, Quick Controls
2 and Quick Effects; `d3dcompiler_47` is needed by the D3D11 RHI and
`opengl32sw` keeps a software OpenGL fallback available.

## The staged FFI crates

`tools/package-qt.ps1` is the authority for this list. It asserts every DLL
below in `target/release`, copies each one into the staging folder, and later
asserts that the launched staged process loaded it from that folder. The
workflow builds and tests exactly the same set, in one Cargo invocation each.

| Cargo package | Staged DLL |
|---|---|
| `ferrous-ffi` | `ferrous_ffi.dll` |
| `ferrous-tiktok-ffi` | `ferrous_tiktok_ffi.dll` |
| `ferrous-vst3-ffi` | `ferrous_vst3_ffi.dll` |
| `ferrous-autotune-ffi` | `ferrous_autotune_ffi.dll` |
| `ferrous-config-ffi` | `ferrous_config_ffi.dll` |
| `ferrous-obsimport-ffi` | `ferrous_obsimport_ffi.dll` |
| `ferrous-preflight-ffi` | `ferrous_preflight_ffi.dll` |
| `ferrous-diagnostics-ffi` | `ferrous_diagnostics_ffi.dll` |
| `ferrous-filters-ffi` | `ferrous_filters_ffi.dll` |
| `ferrous-multiview-ffi` | `ferrous_multiview_ffi.dll` |
| `ferrous-migrate-ffi` | `ferrous_migrate_ffi.dll` |
| `ferrous-vertical-ffi` | `ferrous_vertical_ffi.dll` |
| `ferrous-hotkeys-ffi` | `ferrous_hotkeys_ffi.dll` |
| `ferrous-remote-ffi` | `ferrous_remote_ffi.dll` |
| `ferrous-remote-dispatch-ffi` | `ferrous_remote_dispatch_ffi.dll` |

`ui-qt/CMakeLists.txt` includes exactly those fifteen FFI headers and has a copy
rule for each staged DLL, so this is the shell's real dependency set, not a
guess.

Crates that are **not** built or staged here include `ferrous-webdock`,
`ferrous-update-ffi`, `ferrous-chatrules-ffi`,
`ferrous-loudness-ffi`, `ferrous-templates-ffi`,
`ferrous-streamservices-ffi`, `ferrous-scenecheck-ffi`,
`ferrous-watchdog-ffi` and `ferrous-automation-ffi`.
The Qt shell does not include their headers or stage their DLLs. The workflow
deliberately does not use `cargo build --workspace`: that would compile the
egui app and bench, adding minutes without covering anything the Qt package
ships.

## Job structure

1. **Restore Qt** from the `C:\qt-ci` cache, or run `aqtinstall` into
   `C:\qt-ci\6.8.3\msvc2022_64`.
2. **Restore KDDockWidgets** from `C:\kddw-src`, `C:\kddw-build` and
   `C:\kddw-install`, or clone tag `v2.5.1` and build/install it with:

   ```text
   -DKDDockWidgets_FRONTENDS=qtquick
   -DKDDockWidgets_QML_MODULE=ON
   -DKDDockWidgets_EXAMPLES=OFF
   -DKDDockWidgets_TESTS=OFF
   ```

3. **Set up MSVC**, Rust `1.100.0` and the `Swatinem/rust-cache` entry keyed
   `qt-shell`.
4. **Build every staged FFI crate** in one invocation:

   ```bat
   cargo build --release --locked -p ferrous-ffi -p ferrous-tiktok-ffi ^
     -p ferrous-vst3-ffi -p ferrous-autotune-ffi -p ferrous-config-ffi ^
     -p ferrous-obsimport-ffi -p ferrous-preflight-ffi ^
     -p ferrous-diagnostics-ffi -p ferrous-filters-ffi -p ferrous-multiview-ffi ^
     -p ferrous-migrate-ffi -p ferrous-vertical-ffi -p ferrous-hotkeys-ffi ^
     -p ferrous-remote-ffi -p ferrous-remote-dispatch-ffi
   ```

   The step then asserts that all fifteen DLLs exist in `target/release`.
5. **Test every staged FFI crate** with the same package list and
   `cargo test --locked --profile ci-test`. This runs the unit, integration,
   header and doc tests, so a broken schema, validator or FFI header fails CI
   before the Qt build and packaging run.
6. **Fetch the WebView2 SDK** (`qt-webview-spike/download-sdk.ps1`) if the
   cached `qt-webview-spike/sdk` tree is absent. That tree is gitignored, but
   `ui-qt/CMakeLists.txt` needs its `include/WebView2.h` and
   `x64/WebView2Loader.dll`; the packaging script stages the loader.
7. **Configure and build `ui-qt`** with Ninja, pointing `CMAKE_PREFIX_PATH` at
   Qt and the KDDW install, and `KDDW_QML_IMPORT_DIR` at the KDDW build tree.
8. **Fetch Qt licence texts** (LGPL-3.0 and GPL-3.0) and pass their directory to
   the packaging script.
9. **Stage the payload** with `pwsh -File tools/package-qt.ps1 -SkipBuild`
   into `target/qt-package/`. The script runs `windeployqt`, copies the fifteen
   FFI DLLs, `WebView2Loader.dll`, `kddockwidgets-qt62.dll`,
   `com/kdab/dockwidgets`, the licence texts and `THIRD-PARTY-NOTICES.md`, then
   launches the staged exe and zips the folder. If the script's built-in 6 s
   launch fails after a complete payload (a GPU-less runner), the workflow
   records `PACKAGE_LAUNCH_FAILED=1` instead of failing, but only after
   re-checking the complete staging list.
10. **`qt-deploy-check`** validates the staged tree (see below).
11. **`--verify`** runs the staged shell from a disposable profile and asserts
    the full scripted evidence sequence completed (see below).
12. **`--verify-restore`** runs a fresh staged process against the fixture that
    `--verify` saved, and asserts the layout came back.
13. **Ensure portable zip** creates a CI zip if the package script failed
    before its own zip step.
14. **Optional smoke launch** retries the staged executable only when the
    package script's own launch failed after a complete staging. It sets
    `QT_QUICK_BACKEND=software` and `QT_OPENGL=software`, waits 5 s and passes
    if the process stays alive. If the runner has no GPU and the log contains a
    graphics/D3D/QRhi error, the step warns and skips instead of failing. Any
    other early exit fails the job.
15. **Upload artifacts** (see below).

## What `qt-deploy-check` asserts

The staged folder must contain, non-empty:

- `ferrous_qt.exe`
- all fifteen staged FFI DLLs: `ferrous_ffi.dll`, `ferrous_tiktok_ffi.dll`,
  `ferrous_vst3_ffi.dll`, `ferrous_autotune_ffi.dll`,
  `ferrous_config_ffi.dll`, `ferrous_obsimport_ffi.dll`,
  `ferrous_preflight_ffi.dll`, `ferrous_diagnostics_ffi.dll`,
  `ferrous_filters_ffi.dll`, `ferrous_multiview_ffi.dll`,
  `ferrous_migrate_ffi.dll`, `ferrous_vertical_ffi.dll`,
  `ferrous_hotkeys_ffi.dll`, `ferrous_remote_ffi.dll`,
  `ferrous_remote_dispatch_ffi.dll`
- `WebView2Loader.dll` (a load-time import of `ferrous_qt.exe`)
- `kddockwidgets-qt62.dll`
- `com/kdab/dockwidgets/qmldir`, `kddockwidgetsplugin.dll` and
  `kddockwidgets.qmltypes`
- `Qt6Core.dll`, `Qt6Quick.dll`, `Qt6QuickEffects.dll`
- `qml/QtQuick/Effects/qmldir` and `qml/QtQuick/Dialogs/qmldir`
- `platforms/qwindows.dll`
- `licenses/` with `Qt-LGPL-3.0.txt`, `Qt-GPL-3.0.txt` and
  `KDDockWidgets-LICENSE.txt`
- `THIRD-PARTY-NOTICES.md`

It also fails if a GPL-only Qt module is staged: Qt Charts, Quick 3D, Graphs,
Virtual Keyboard, Quick Timeline or Lottie (DLLs or their `qml/` module
directories). The shell is shipped under LGPL-3.0, so those modules must not
enter the payload.

## What `--verify` and `--verify-restore` validate

Both steps run the **staged** executable, not the build-tree copy, with
`QT_ASSUME_STDERR_HAS_CONSOLE=1` and `QML_IMPORT_TRACE=1`. `APPDATA`,
`LOCALAPPDATA`, `TEMP` and `TMP` point into `target/qt-package/verify/`, so the
run never reads or writes the runner's profile or an existing dock layout.
Screenshots, QML logs and fixtures go to `target/qt-package/verify/shell/`.

`--verify` drives the scripted evidence sequence: the default KDDW layout, a
tab group and a floating group, collection CRUD through the FFI, the browser
dock, soundboard, TikTok LIVE and chat, VST3 scan/load/state, Controls/Mixer,
Settings, OBS import, pre-flight, diagnostics, filters and multiview. It saves
`ferrous-dock-layout.json`, `soundboard-pads.json`, `tiktok.json`,
`vst3-state.json` and `collection.json` beside the screenshots. The step passes
only when the process exits 0, the log contains `[verify] verify done`, and at
least ten screenshots were written.

`--verify-restore` is a fresh process in the same directory. It loads the saved
envelope and reopens the docks that the fixture stores as closed, then logs the
restored layout. The step passes only when the process exits 0 and the log
contains `[verify-restore] status: restored layout` and
`[verify-restore] open:`.

On a runner with only `Microsoft Basic Display`/`Basic Render`/`Remote
Display` (no hardware GPU), `--verify` may not finish the rendering sequence.
In that case the step records a warning and continues without setting
`VERIFY_OK`, so `--verify-restore` is skipped; the full log and any screenshots
are still uploaded. A missing DLL, missing QML module or Qt platform-plugin
failure is **not** excused by the GPU check and fails the job. A timeout is
treated the same way as a graphics failure on a GPU-less runner, and as a
failure on a runner with a real GPU.

The exact case list and per-case evidence are documented in
[`ui-qt/README.md`](../ui-qt/README.md).

### Two tiers: a lane smoke and the full evidence run

The full suite is seven minutes, and a lane used to pay it twice (once for its own
change, once for `--verify-restore`) before anyone could see a result. It is now split:

| Tier | Command | Cost | What it is for |
|---|---|---|---|
| boot smoke | `--verify-smoke` | **~6 s** | does the shell start, does the engine come up, does the shared-texture preview deliver a frame (`01-default-texture.png`)? |
| lane smoke | `--verify-smoke --verify-from A --verify-to B` | prelude + `(B-A+1) x 1.2 s` + waits | a lane's own cases against a shell that is already alive |
| prefix | `--verify-to B` | `B x 1.2 s` | bisecting a regression: the first B cases, contiguously |
| full | `--verify` | **6.6 min** (+ 19 s for `--verify-restore`) | the release evidence: every case, every screenshot |

`--verify-smoke [N]` runs cases `0..N` first (default `2`: engine up and the first shared frame) and
then jumps to `--verify-from`. Its last action is `[verify] summary: kind=... | smoke=... |
range=A..B | ticks=N | failures=M | seconds=S | RESULT=PASS|FAIL`, and the process exits **1** when
any case called `verifyAssert` with a false value. A smoke run with no range is a boot-only run and
also prints a verdict, which makes it usable as a post-build gate in one line:

```powershell
# GUI-subsystem executable: without this, Qt sends QML console output to the debugger and both
# stdout and stderr stay empty (the log file only carries the Rust engine's own lines).
$env:QT_ASSUME_STDERR_HAS_CONSOLE = "1"
ui-qt\build\ferrous_qt.exe --verify-smoke --verify-dir ui-qt\build\verify 2>&1 |
  Select-String 'summary'
# qml: [verify] summary: kind=boot-smoke | smoke=true | range=0..0 | ticks=2 | failures=0 |
#      seconds=2.3 | RESULT=PASS
```

Measured on this machine (RTX 4070 Ti SUPER, warm build): boot smoke **5.5 s** wall; a 31-case
prefix **38.6 s**; the full suite **395.9 s** with 182 screenshots, and `--verify-restore` **18.8 s**.

**The suite is stateful, so a jump is not free.** Cases share fixtures and open docks for each other;
a case that captions a dock an earlier case opened will wait forever if it is jumped into on its own
(a real example: jumping to the Link block with the Link dock closed). Two consequences:

1. A lane's block must **open and seed everything it captions**, which is a rule for new cases, not a
   property of the harness.
2. A wedge is now a failure instead of a hang: a watchdog aborts a run that makes no progress for
   **three minutes** with `kind=watchdog` and exit 1. Before this, a stuck case sat until the outer
   timeout killed the shell (six minutes, observed).

`--verify` exits **1** when a case failed or the watchdog aborted; it does not always exit 0.
`finishVerify` prints the summary and ends the process with
`Qt.exit(root.verifyFailures > 0 ? 1 : 0)` (`ui-qt/VerifyHarness.qml`), so the gate is the exit code
**and** the log lines (`[verify] verify done`, `[verify] summary: … RESULT=PASS`) plus the screenshots.
**Only the full run counts as merge or release evidence**; a smoke run says "this lane did not break
the shell", nothing more.

## Artifacts

Every run uploads `ferrous-qt-package-win64` with:

- `target/qt-package/*.zip` (the portable package; a CI zip is created if the
  package script failed before its own zip step)
- `target/qt-package/verify/` (the package script's launch evidence, plus the
  `shell/` screenshots and verify/restore logs)
- `target/qt-package/windeployqt.log`
- `target/qt-package/package.log`
- `target/qt-package/ci-smoke-*.log` when the fallback smoke launch ran

When the job fails, a second `ferrous-qt-verify-evidence` artifact uploads the
same `verify/` folder and the packaging logs, so the verify screenshots and
stdout/stderr are easy to find. Both artifacts are kept for 7 days. The job has
`contents: read` permission and does not sign, attest or publish anything.

## Caches and expected runtime

| Cache | Key | Contents |
|---|---|---|
| Qt | `qt-<os>-6.8.3-win64_msvc2022_64-aqt-3.3.0-v1` | `C:\qt-ci` |
| KDDockWidgets | `kddw-<os>-2.5.1-qt6.8.3-win64_msvc2022_64-v1` | source, build and install trees |
| WebView2 SDK | `webview2-sdk-1.0.4370.26-v1` | `qt-webview-spike/sdk` |
| Cargo | `qt-shell` (`Swatinem/rust-cache`) | registry plus `target/release` and `target/ci-test` |

`cache-workspace-crates: true` keeps unchanged workspace crates from
recompiling. Same-repository PRs may save their own cache; forks only restore,
so a fork cannot evict the trusted cache. `ui-qt/build` is not cached and is
rebuilt every run.

With warm caches the job is usually about **12–20 minutes**:

- Rust release build of the fifteen staged crates: 2–4 minutes (incremental);
- `ci-test` suites: 3–5 minutes (the `ferrous-ffi` engine-lifecycle suite alone
  is about 2 minutes locally; 377 tests passed on the development machine);
- `ui-qt` build: 2–3 minutes;
- WebView2 SDK restore: seconds when cached, under a minute when fetched;
- stage + `windeployqt`: 1–2 minutes;
- `--verify`: 3–6 minutes (157 s locally for 78 screenshots on a machine that
  predates the current multiview cases);
- `--verify-restore`: about 1 minute.

A cold run is typically **25–40 minutes**, dominated by the release build and
the `ci-test` dependency build. The job timeout is 60 minutes, a guard rather
than an expectation. If you change the pinned Qt/KDDW/WebView2 versions, bump
the `-v1` suffix on the corresponding cache key. If you change the cargo flags
or test profile, bump the cargo cache key so a stale profile cannot occupy it.

## What this job cannot test

- **GPU behaviour and performance.** GitHub-hosted Windows runners have no
  hardware GPU. The job can prove the package stages and the process starts
  (possibly on WARP or the software path); it cannot validate D3D11 hardware
  selection, the D3D12 engine shared-texture ring, 60 fps cadence, GPU memory
  or the `render_bench`/`gpu-probe` budgets. `docs/GPU-BUDGET.md` still requires
  a measured before/after on real hardware.
- **Hardware capture.** WGC/DXGI capture, encoders (NVENC), audio devices,
  real VST3 plugins and live TikTok connections are not available on the
  runner. `--verify` uses fixtures and offline paths; a missing plugin is a
  warning, not a package failure.
- **Pointer interaction.** Dragging, tab reordering, side bars and floating
  native windows are manual/KDDW behaviours. `--verify` opens, floats, tabs and
  restores docks programmatically; it does not drag them.
- **Visual parity.** Screenshots are evidence, not a pixel comparison. No
  SSIM/VMAF gate runs here.
- **A full engine run.** `ferrous_ffi.dll` is built and loaded, but a GPU-less
  launch may not produce engine frames or start an encoder. The shell's engine
  chip may show `engine: not built` or a start failure without failing
  packaging.
- **The installer and signing.** Inno Setup, code signing, SmartScreen and the
  final `dist/` integration are separate release steps.
- **The shipping installer path.** The workflow never writes or tests
  `dist/`, `dist-redist/` or `release/`.
- **The other FFI crates.** `ferrous-webdock`, `ferrous-update-ffi`,
  `ferrous-chatrules-ffi`, `ferrous-loudness-ffi`, `ferrous-templates-ffi`,
  `ferrous-streamservices-ffi`, `ferrous-scenecheck-ffi`,
  `ferrous-watchdog-ffi` and `ferrous-automation-ffi` are not linked by the Qt
  shell and are not staged, so this job neither builds nor tests them. Their own
  coverage comes from `Windows build`.
- **Browser home assets and the test VST3 bundle in the package.**
  `tools/package-qt.ps1` stages the executable, the fifteen FFI DLLs,
  `WebView2Loader.dll`, the KDDW runtime/QML module, licences and notices, but
  not the CMake-staged `web/browser-home.html` or
  `vst3-plugins/FerrousTestGain.vst3`. The packaged Browser dock therefore falls
  back to `https://example.com/` when the home page is absent, and `--verify`
  logs the missing test plugin and continues. That is a packaging-script gap
  rather than a CI assertion; fix it in `tools/package-qt.ps1` when the
  Browser/dock packaging task owns it.

## Local equivalent

The workflow mirrors [the packaging guide](QT-PACKAGING.md) and
[the ui-qt build instructions](../ui-qt/README.md). Locally, with the same Qt
and KDDW prefixes:

```powershell
# 1. Build the fifteen staged DLLs exactly as CI does (one invocation).
cargo build --release --locked `
  -p ferrous-ffi -p ferrous-tiktok-ffi -p ferrous-vst3-ffi `
  -p ferrous-autotune-ffi -p ferrous-config-ffi -p ferrous-obsimport-ffi `
  -p ferrous-preflight-ffi -p ferrous-diagnostics-ffi `
  -p ferrous-filters-ffi -p ferrous-multiview-ffi `
  -p ferrous-migrate-ffi -p ferrous-vertical-ffi -p ferrous-hotkeys-ffi `
  -p ferrous-remote-ffi -p ferrous-remote-dispatch-ffi

# 2. Run the same portable suites.
cargo test --locked --profile ci-test `
  -p ferrous-ffi -p ferrous-tiktok-ffi -p ferrous-vst3-ffi `
  -p ferrous-autotune-ffi -p ferrous-config-ffi -p ferrous-obsimport-ffi `
  -p ferrous-preflight-ffi -p ferrous-diagnostics-ffi `
  -p ferrous-filters-ffi -p ferrous-multiview-ffi `
  -p ferrous-migrate-ffi -p ferrous-vertical-ffi -p ferrous-hotkeys-ffi `
  -p ferrous-remote-ffi -p ferrous-remote-dispatch-ffi

# 3. Build and stage (or add -SkipBuild to reuse ui-qt/build).
pwsh -File tools/package-qt.ps1 `
  -QtPrefix D:\Qt\6.8.3\msvc2022_64 `
  -KddwInstallPrefix D:\build\kddw-install `
  -KddwBuildPrefix D:\build\kddw `
  -KddwSourceDir D:\KDDockWidgets

# 4. Run the same evidence commands the CI steps use.
$staging = 'target/qt-package/FerrousStudio-Qt'
& "$staging\ferrous_qt.exe" --verify --verify-dir target/qt-package/verify/shell
& "$staging\ferrous_qt.exe" --verify-restore --verify-dir target/qt-package/verify/shell
```

The CI-only `qt-deploy-check` assertions are the list in
[What `qt-deploy-check` asserts](#what-qt-deploy-check-asserts); they run in the
workflow rather than in the local packaging script. The packaged launch needs a
GPU/desktop; on a headless machine the script's own launch check and `--verify`
may not complete even though staging is correct.
