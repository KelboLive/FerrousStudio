# Qt shell CI

`.github/workflows/qt.yml` builds and validates the Qt Quick shell package on a
Windows runner. It is separate from the shipping `Windows build` workflow: it
writes only `target/qt-package/`, never `dist/`, `dist-redist/` or `release/`,
and it publishes no releases or artifacts outside the Actions run.

The job is a packaging check, not a performance or interaction test. See
[What this job cannot test](#what-this-job-cannot-test).

## Trigger

The workflow runs:

- on `workflow_dispatch`; and
- on `pull_request` when a changed file matches:
  `ui-qt/**`, `crates/ferrous-ffi/**`, `Cargo.toml`, `Cargo.lock`,
  `.cargo/**`, `tools/package-qt.ps1`, `THIRD-PARTY-NOTICES.md`, `LICENSE`,
  `.github/workflows/qt.yml`, or `vendor/**`.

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

Qt is installed with the restricted archive set `qtbase qtdeclarative qtsvg
d3dcompiler_47 opengl32sw`. `qtdeclarative` supplies QML, Quick, Quick Controls
2 and Quick Effects; `d3dcompiler_47` is needed by the D3D11 RHI and
`opengl32sw` keeps a software OpenGL fallback available.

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

3. **Set up MSVC** and build `cargo build --release --locked -p ferrous-ffi`.
4. **Configure and build `ui-qt`** with Ninja, pointing
   `CMAKE_PREFIX_PATH` at Qt and the KDDW install, and
   `KDDW_QML_IMPORT_DIR` at the KDDW build tree.
5. **Stage the payload** with `pwsh -File tools/package-qt.ps1 -SkipBuild`
   into `target/qt-package/`. The script runs `windeployqt`, copies
   `ferrous_ffi.dll`, `kddockwidgets-qt62.dll`, `com/kdab/dockwidgets`, the
   licence texts and `THIRD-PARTY-NOTICES.md`, then zips the folder.
6. **`qt-deploy-check`** validates the staged tree (see below).
7. **Optional smoke launch** retries the staged executable only when the
   package script's own 6 s launch failed after a complete staging. It sets
   `QT_QUICK_BACKEND=software` and `QT_OPENGL=software`, waits 5 s and passes if
   the process stays alive. If the runner has no GPU and the log contains a
   graphics/D3D/QRhi error, the step warns and skips instead of failing. Any
   other early exit fails the job.
8. **Upload artifacts** from `target/qt-package/`.

## What `qt-deploy-check` asserts

The staged folder must contain, non-empty:

- `ferrous_qt.exe`
- `ferrous_ffi.dll`
- `kddockwidgets-qt62.dll`
- `com/kdab/dockwidgets/qmldir` and the QML plugin DLL
- `Qt6Core.dll`, `Qt6Quick.dll`, `Qt6QuickEffects.dll`
- `qml/QtQuick/Effects/qmldir`
- `platforms/qwindows.dll`
- `licenses/` with `Qt-LGPL-3.0.txt`, `Qt-GPL-3.0.txt` and
  `KDDockWidgets-LICENSE.txt`
- `THIRD-PARTY-NOTICES.md`

It also fails if a GPL-only Qt module is staged: Qt Charts, Quick 3D, Graphs,
Virtual Keyboard, Quick Timeline or Lottie (DLLs or their `qml/` module
directories). The shell is shipped under LGPL-3.0, so those modules must not
enter the payload.

## Artifacts

The workflow uploads the `ferrous-qt-package-win64` artifact with:

- `target/qt-package/*.zip` (the portable package; a CI zip is created if the
  package script failed before its own zip step)
- `target/qt-package/verify/` (the package script's launch evidence)
- `target/qt-package/windeployqt.log`
- `target/qt-package/package.log`
- `target/qt-package/ci-smoke-*.log` when the fallback smoke launch ran

Artifacts are kept for 7 days. The job has `contents: read` permission and does
not sign, attest or publish anything.

## Expected runtime

With warm caches the job is usually about **6–10 minutes**. A cold run is
typically **12–18 minutes**, dominated by the Rust release build; the restricted
Qt download is under a minute and KDDW is a small QtQuick-only build. The job
timeout is 30 minutes.

Caches are keyed by Qt version/architecture/aqt version and by KDDW
version/Qt version. If you change the build flags or pinned versions, bump the
`-v1` suffix on the corresponding cache key in the workflow. Run the workflow
once via **Actions → Qt shell packaging → Run workflow** to seed the caches when
there is no matching cache from the base branch.

## What this job cannot test

- **GPU behaviour.** GitHub-hosted Windows runners have no hardware GPU. The
  job can prove the package stages and the process starts (possibly on WARP or
  the software path); it cannot validate D3D11 hardware selection, the D3D12
  engine shared-texture ring, or 60 fps cadence.
- **Docking interaction.** Dragging, tab reordering, floating native windows
  and redocking are manual/KDDW behaviours. The job only checks that the KDDW
  runtime and QML module are present and that the QML import resolves at
  startup.
- **Visual output.** No screenshots or pixel comparisons are produced.
- **Installer and signing.** Inno Setup, code signing, SmartScreen and the final
  `dist/` integration are separate release steps.
- **A full engine run.** `ferrous-ffi` is built, but a GPU-less launch may not
  produce engine frames. The shell's engine chip may show `engine: not built`
  or a start failure without failing packaging.
- **The shipping installer path.** The workflow never writes or tests
  `dist/`, `dist-redist/` or `release/`.

## Local equivalent

The workflow mirrors [the packaging guide](QT-PACKAGING.md) and
[the ui-qt build instructions](../ui-qt/README.md). Locally, with the same Qt
and KDDW prefixes:

```powershell
cargo build --release -p ferrous-ffi
pwsh -File tools/package-qt.ps1 `
  -QtPrefix D:\Qt\6.8.3\msvc2022_64 `
  -KddwInstallPrefix D:\build\kddw-install `
  -KddwBuildPrefix D:\build\kddw `
  -KddwSourceDir D:\KDDockWidgets
```

Use `-SkipBuild` to reuse an existing `ui-qt/build`. The CI-only
`qt-deploy-check` assertions are the list in
[What `qt-deploy-check` asserts](#what-qt-deploy-check-asserts); they run in the
workflow rather than in the local packaging script.
