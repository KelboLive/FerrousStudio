# Qt shell packaging

`tools/package-qt.ps1` builds and deploys the Qt Quick shell into a runnable
folder and portable zip. It is a local packaging step, not the shipping egui
release pipeline: it never writes `dist/`, `dist-redist/` or `release/`.

## Usage

Build the engine DLL first, then run the script from the repository root:

```powershell
cargo build --release -p ferrous-ffi
pwsh -File tools/package-qt.ps1
```

The script configures/builds `ui-qt` with the documented CMake/Ninja setup,
calls `windeployqt`, stages the pieces it does not know about, smoke-tests the
staged executable, and zips the result.

To reuse an existing `ui-qt/build` instead of rebuilding:

```powershell
pwsh -File tools/package-qt.ps1 -SkipBuild
```

Defaults:

| Parameter | Default |
|---|---|
| `-BuildDir` | `ui-qt\build` |
| `-OutputDir` | `target\qt-package` |
| `-QtPrefix` | `D:\Qt\6.8.3\msvc2022_64` |
| `-KddwInstallPrefix` | `D:\build\kddw-install` |
| `-KddwBuildPrefix` | `D:\build\kddw` |
| `-Configuration` | `Release` |
| `-SkipBuild` | off |

Optional: `-QtLicenseDir` (local Qt licence texts), `-KddwSourceDir` (defaults
to `D:\KDDockWidgets` when present) and `-VcVars` (otherwise auto-detected with
`vswhere`). The script refuses an output directory that is inside `dist/`,
`dist-redist/` or `release/`.

Output:

```text
target\qt-package\
  FerrousStudio-Qt\                    runnable package folder
  FerrousStudio-Qt-<version>-win64.zip portable zip
  verify\launch-summary.txt            launch evidence
  verify\launch-stderr.log             Qt/QML log
  windeployqt.log
```

## What the script stages beyond windeployqt

`windeployqt --release --qmldir ui-qt` handles Qt DLLs, plugins (including
`platforms\qwindows.dll`) and the standard `qml/` tree. It does **not** know
about:

- `kddockwidgets-qt62.dll` (copied from the KDDW build/install `bin/`);
- KDDW's `com/kdab/dockwidgets` QML module (qmldir, QML files, plugin DLL,
  qmltypes) from the KDDW build tree;
- `ferrous_ffi.dll` from `target\release`;
- Qt and KDDW licence texts under `licenses/`;
- `THIRD-PARTY-NOTICES.md` (and `LICENSE`).

The KDDW `.exp`, `.lib`, `.pdb` and `.ilk` files from the build tree are not
shipped. `Qt6QuickEffects.dll` and its `qml/QtQuick/Effects` module are required
by `PreviewPanel.qml`; the script checks they were deployed.

## Verification

The staged exe is launched from a temporary working directory with `APPDATA`,
`LOCALAPPDATA`, `TEMP` and `TMP` redirected to a disposable profile. It starts
with `KDDW_QML_IMPORT`, `FERROUS_FFI_DLL`, `QML_IMPORT_PATH` and
`QML2_IMPORT_PATH` removed, so the test cannot accidentally use the user's
profile or environment overrides. The script then:

- requires the process to stay alive for 6 seconds;
- reads the process module list and requires
  `kddockwidgets-qt62.dll` and `ferrous_ffi.dll` to be loaded from the staged
  folder;
- scans the Qt log for the `KDDW import paths` line, the
  `com.kdab.dockwidgets` import and the staged `ferrous_ffi.dll` path;
- fails on `module "com.kdab.dockwidgets" is not installed` or a
  `FerrousShell/Main` load failure;
- kills only the PID it launched (never a broad process-name kill).

`verify/launch-summary.txt` records the PID, both module paths and which
`com.kdab.dockwidgets/qmldir` won. This development exe still contains the
compile-time `KDDW_QML_IMPORT_DIR` fallback (`D:/build/kddw`), so on this machine
the QML module may resolve from that fallback even though the staged module is
present. A clean machine has no such fallback and uses the staged copy. An
isolation run with `D:\build\kddw\com\kdab\dockwidgets` temporarily hidden also
stayed alive and loaded the staged qmldir; the build tree was restored
immediately afterwards. The script's file checks still fail immediately if the
staged module or DLL is missing.

## Known warnings

- **KDDW `qmldir` / `linktarget`.** KDDW's qmldir contains
  `linktarget kddockwidgetsplugin`. CMake emits: the plugin is a dependency of
  `ferrous_qt`, but the link target does not exist, so the plugin is not linked.
  The app links KDDockWidgets directly and the QML plugin is optional; the
  plugin DLL is still staged. Keep the upstream qmldir line and re-test if the
  frontend/build changes.
- **Qt licence text download.** The aqt Qt package used here does not install
  `LGPL-3.0-only.txt`. The script downloads the canonical LGPLv3 text from
  `gnu.org` (the GPLv3 text is sourced locally). For an offline/reproducible CI
  run, put the texts in the Qt prefix's `LICENSES/` directory or pass
  `-QtLicenseDir`.
- **MSVC runtime.** Running `windeployqt` under `vcvars64.bat` deploys
  `vc_redist.x64.exe` (about 19 MB). It is not installed automatically. If the
  release relies on the Inno Setup VC++ redist step instead, add
  `--no-compiler-runtime` to the script later and test the target machine.
- `windeployqt` also skips the OpenSSL backend (no OpenSSL root configured) and
  Qt's `designer` QML directory. Both are expected for this app.

## Remaining release-workflow work (not changed here)

- Add a CI `qt-deploy-check`: build `ui-qt`, run this script (or the same
  deploy steps), then fail if `ferrous_qt.exe`, `platforms\qwindows.dll`,
  `Qt6Core.dll`, `Qt6QuickEffects.dll`, `ferrous_ffi.dll`,
  `kddockwidgets-qt62.dll`, `com\kdab\dockwidgets\qmldir`,
  `com\kdab\dockwidgets\kddockwidgetsplugin.dll`, the licence texts or
  `THIRD-PARTY-NOTICES.md` are missing. Also assert the process smoke test and
  scan for forbidden GPL-only Qt modules (`qml\QtQuick3D`, `Timeline`,
  `VirtualKeyboard`).
- Integrate the Qt package into Inno Setup. `installer/FerrousStudio.iss`
  currently installs `..\dist\*`; either produce the Qt payload into a separate
  staging tree and add a second `[Files]` entry / define, or make the Qt package
  the `dist` content when the Qt shell becomes the shipping shell. Keep Qt
  app-local under `{app}`, ship `licenses/`, and do not add runtime checks that
  prevent replacing Qt DLLs. The current `..\release` output path must not be
  reused by this script.
- Pin the Qt version and package hash in CI, cache the Qt install, and publish
  the Qt SBOM / source offer (`docs/QT-LICENSING.md`).
- Sign the exe/zip/installer as today; this script does not sign anything.
