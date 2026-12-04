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

`-SkipBuild` skips CMake only. The virtual camera source
(`ferrous-vcam-source`) and the OBS plugin host (`ferrous-obs-host`) are built
on demand when `target\release` lacks them, so a `-SkipBuild` run still produces
a complete payload; the FFI DLLs are never built here.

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
- `ferrous_ffi.dll` and the fourteen feature FFI DLLs
  (`ferrous_tiktok_ffi.dll`, `ferrous_vst3_ffi.dll`, `ferrous_autotune_ffi.dll`,
  `ferrous_config_ffi.dll`, `ferrous_obsimport_ffi.dll`,
  `ferrous_preflight_ffi.dll`, `ferrous_diagnostics_ffi.dll`,
  `ferrous_filters_ffi.dll`, `ferrous_multiview_ffi.dll`,
  `ferrous_migrate_ffi.dll`, `ferrous_vertical_ffi.dll`,
  `ferrous_hotkeys_ffi.dll`, `ferrous_remote_ffi.dll`,
  `ferrous_remote_dispatch_ffi.dll`) from `target\release`;
- `WebView2Loader.dll` from the `ui-qt` build directory;
- `ffmpeg.exe` (the pinned GPL build; `ffprobe` is test-only and is not staged),
  resolved from `-FfmpegPath`, `FFMPEG_BIN`, `dist\ffmpeg.exe` or `PATH`, and its
  licence under `licenses/ffmpeg-LICENSE.txt` when available;
- `ferrous_vcam.dll` — the Media Foundation virtual-camera source, built as
  `ferrous-vcam-source`'s cdylib (`target\release\ferrous_vcam_source.dll`, built
  on demand when absent) and staged under the name the app and the Windows Frame
  Server load. It is inert until registered machine-wide;
  `installer/FerrousQt.iss` runs `regsvr32 /s` after the copy and unregisters it
  on uninstall;
- `ferrous-obs-host.exe` — the out-of-process OBS plugin host, in the package
  root beside the shell because `ferrous_obs::host_path()` resolves
  `<exe>\ferrous-obs-host.exe` (or `FERROUS_OBS_HOST`). It still needs a local
  OBS Studio 30-32 install for its `libobs`;
- Qt and KDDW licence texts under `licenses/`;
- `THIRD-PARTY-NOTICES.md` (and `LICENSE`).

That payload list is written down four times: this script (what it stages and
what it asserts), the post-build copies in `ui-qt/CMakeLists.txt`, the
compile-time `FileExists` guard in `installer/FerrousQt.iss`, and the FFI crate
lists in `.github/workflows/qt.yml`. `tools/check-payload-parity.ps1` extracts
all six sets, maps cargo crate names to DLL names and exits 1 with the missing
names and `file:line` when they disagree (2 if a list cannot be parsed). The Qt
workflow runs it immediately after checkout, so a new FFI DLL that misses one
list fails the PR instead of producing an installer that silently does not check
it. `ffmpeg.exe`, `ferrous_vcam.dll` and `ferrous-obs-host.exe` are not FFI
DLLs, so they have no crate row; the same script checks each of them for all
three of stage, assert and installer guard.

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

## Installer and uninstaller (`installer/FerrousQt.iss`)

The preview installer is separate from the shipping egui installer. It stages the
package folder produced above, installs per user by default and compiles only
when the payload is complete. `docs/QT-INSTALLER.md` covers coexistence and
signing; the uninstall data-offer contract below is authoritative over its older
Yes/No description.

```powershell
pwsh -File tools/package-qt.ps1 -SkipBuild
ISCC /DAppVersion=1.1.6 installer/FerrousQt.iss
# output: target\qt-package\FerrousStudio-Qt-1.1.6-Setup.exe
```

Before compiling, the script asserts that the payload contains `ferrous_qt.exe`,
all fifteen FFI DLLs (`ferrous_ffi`, `_tiktok_`, `_vst3_`, `_autotune_`,
`_config_`, `_obsimport_`, `_preflight_`, `_diagnostics_`, `_filters_`,
`_multiview_`, `_migrate_`, `_vertical_`, `_hotkeys_`, `_remote_`,
`_remote_dispatch_`), `ferrous_vcam.dll`, `ferrous-obs-host.exe`,
`WebView2Loader.dll`, `kddockwidgets-qt62.dll`, the
`com\kdab\dockwidgets` QML module (`qmldir` + plugin), `qml\QtQuick\Dialogs`
(and its `Qt6QuickDialogs2*` DLLs), `qml\QtQuick\Effects`,
`platforms\qwindows.dll`, `Qt6Core.dll`, `Qt6Quick.dll`, `Qt6QuickEffects.dll`,
the two Qt licence texts, the KDDockWidgets licence, `THIRD-PARTY-NOTICES.md`
and `LICENSE`. A stale `target\qt-package` fails the compile with the missing
file named, instead of producing an installer that cannot start on a clean
machine.

Install defaults:

| Setting | Value |
|---|---|
| Install mode | current user, no UAC (`PrivilegesRequired=lowest`) |
| Default directory | `%LOCALAPPDATA%\Programs\Ferrous Studio Qt Preview` |
| All-users override | `/ALLUSERS` (elevates; Program Files; enables the VC++ runtime task) |
| Start menu | `Ferrous Studio Qt Preview`: app, **Third-Party Notices** (Notepad), uninstall |
| Desktop icon | optional task, checked by default (can be unticked) |
| Virtual camera | `Register the virtual camera` task, checked by default: machine-wide `regsvr32 /s` (one UAC prompt in a per-user install, none with `/ALLUSERS`) |
| Add/Remove entry | `Ferrous Studio Qt Preview … (Preview Build)` |

The installer refuses to start while `ferrous_qt.exe`, `Ferrous Studio.exe` or a
raw `ferrous.exe` is running (checked at startup and again before copying files).
The uninstaller applies the same guard. Both checks use `tasklist`/`find` with
absolute tool paths, so no temporary parsing or localized-output matching is
involved.

On a clean Windows 10 machine two optional runtimes may be missing:

- **VC++ 2015-2022 x64.** An all-users install offers the redistributable as a
  visible task. A per-user install (including a silent one) cannot elevate, so it
  copies the payload's `vc_redist.x64.exe` to `{app}\redist` and the Ready page
  explains how to run it. Setup does not offer to launch the app while the
  runtime is missing.
- **WebView2 Evergreen runtime.** Only the browser dock needs it; the Ready page
  adds a non-blocking note when the EdgeUpdate registration is absent.

### Virtual camera and OBS plugin host

The payload ships both; setup is where the virtual camera becomes usable.

- `ferrous_vcam.dll` is a **Media Foundation camera source** (a COM in-proc
  server), not a DirectShow filter. `DllRegisterServer` writes
  `HKLM\Software\Classes\CLSID\{93AC3189-7309-4939-A983-6883CEE48652}` because
  the Windows Frame Server (a service) loads the DLL; there is no HKCU
  equivalent. This is the same machine-wide registration the classic app makes
  from **Tools → Install Virtual Camera**
  (`ferrous_vcam::win::install` → `ShellExecuteW("runas", "regsvr32")`).
- The **Register the virtual camera** task (default on, skipped when the CLSID
  already points at this copy) runs
  `regsvr32 /s "<app>\ferrous_vcam.dll"` after the files are copied. An
  `/ALLUSERS` setup is already elevated and registers without a prompt; a
  per-user setup raises one `ShellExecute("runas")` prompt, and declining it
  leaves the install complete with a note. A silent per-user setup does not
  elevate: pass `/TASKS=vcam` to an elevated (or `/ALLUSERS`) run, or run the
  command above as administrator later.
- The uninstaller unregisters at `usUninstall` (before the DLL is removed), and
  only when the CLSID points at **this** install's copy, so removing the preview
  does not disable a classic-app install. A silent per-user uninstall cannot
  elevate and logs instead of prompting.
- `ferrous-obs-host.exe` needs no registration: it is spawned per `obs_plugin`
  source and only requires OBS Studio 30-32 installed (it loads their `libobs`).
  The Qt Add Source dialog has no `obs_plugin` entry yet (`docs/KNOWN-ISSUES.md`
  `KI-30`).

The portable zip runs no setup, so it registers nothing: an operator who uses
the virtual camera from the zip must run
`regsvr32 /s "<folder>\ferrous_vcam.dll"` once from an elevated prompt (the
same command the installer runs). `docs/KNOWN-ISSUES.md` `KI-29` covers the
registration mode and the 32-bit/DirectShow limits.

### Uninstall data offer

The uninstaller shows a checkbox dialog before removing anything (Inno's
uninstaller has no wizard pages, so the page is built with `CreateCustomForm`).
The program files are always removed; user data is removed only where ticked.
Defaults keep settings, sign-in state and presets, and offer the rebuildable
caches, logs and temp scratch.

| Checkbox | Default | Exact paths removed when ticked |
|---|---|---|
| Settings, profiles and dock layout | off | `%APPDATA%\Ferrous\Ferrous Studio Qt Shell\dock-layout.json`; `HKCU\Software\Ferrous\Ferrous Studio Qt Shell` (QSettings readouts) |
| Sign-in state | off | `%APPDATA%\Ferrous\Ferrous Studio Qt Shell\tiktok.json`; `…\tiktok.session`; `…\vst3-state.json` |
| Presets and templates | off | `%APPDATA%\Ferrous Studio\settings-presets.json`; `…\filter-presets.json`; their `.tmp` half-writes |
| Caches | **on** | `%APPDATA%\Ferrous\Ferrous Studio Qt Shell\webview2-profile\`; `%LOCALAPPDATA%\Ferrous\Ferrous Studio Qt Shell\`; `%APPDATA%\Ferrous Studio\vst3-cache.json` |
| Logs and crash reports | **on** | `%APPDATA%\Ferrous Studio\ferrous-studio.log`; `…\ferrous-studio.previous.log`; `…\native-crash.txt`; `…\crash-*.txt` |
| Temporary scratch | **on** | `%TEMP%\ferrous-qt-*` (includes `ferrous-qt-shell-settings.json`, `ferrous-qt-soundboard.json`); `%TEMP%\ferrous-autotune-*` |

After the selected files are gone, the uninstaller removes
`%APPDATA%\Ferrous\Ferrous Studio Qt Shell`,
`%LOCALAPPDATA%\Ferrous\Ferrous Studio Qt Shell`, `%APPDATA%\Ferrous` and
`%LOCALAPPDATA%\Ferrous` **only if they are now empty**. `RemoveDir` never
deletes a non-empty folder, so the classic app's `%APPDATA%\Ferrous\data\app.ron`
and anything else in the shared parents survive. The script never deletes the
whole `%APPDATA%\Ferrous Studio` folder.

User-data paths are resolved with `{userappdata}`, `{localappdata}` and `HKCU`
for the account that runs the uninstaller. A different administrator uninstalling
an all-users copy therefore leaves the original user's data in place rather than
guessing at another profile.

The presets are genuinely shared: the Qt Settings and Filters panels use the
config crate's stores in `%APPDATA%\Ferrous Studio`, the same folder the classic
app uses. The checkbox is off by default and labelled as shared. If the classic
app must keep its presets, leave it unticked.

The following classic-app paths are **not** offered, because uninstalling the
preview must not make the classic install lose its state:
`%APPDATA%\Ferrous Studio\profiles\`, `active.json`, `settings.json` (and
`.bak`/`.bad`), `scenes.json`, `collections\`, `screenshots\`, `sounds\`,
`plugins\`, `tiktok.json`, `tiktok.session`, `webview\` and
`%APPDATA%\Ferrous\data\app.ron`. Remove the classic app with its own uninstaller
to remove those.

**Recordings guarantee.** No recordings folder and no output path is listed in
the script. Replay-buffer scratch (`replay-*`) is deliberately not offered
either: it can hold recent footage. The manifest's `recordings`, `screenshots`,
`sounds` and `plugins` categories are protected, and the uninstaller form states
in the UI that no video, screenshot or sound is deleted. The exact paths above
are hard-coded (hard-coded on purpose: the installer must not load the Rust
cleanup ABI); the shared names mirror
`crates/ferrous-config-ffi/src/cleanup.rs` and the Qt-specific ones come from
`ui-qt/main.cpp`. Keep the comment block at the top of the `[Code]` section in
sync when the manifest changes.

### Silent mode

| Command | Behaviour |
|---|---|
| `unins000.exe /VERYSILENT` | keeps **all** user data |
| `unins000.exe /VERYSILENT /CLEAN=0` | same as above |
| `unins000.exe /VERYSILENT /CLEAN=1` (or `/CLEAN=all`) | removes every path in the table above |
| `Setup.exe /VERYSILENT` | per-user install, no runtime task, no launch |
| `Setup.exe /VERYSILENT /ALLUSERS` | all-users install; the VC++ task is still interactive-only |

`/CLEAN=1` never includes recordings, because no recording path is compiled into
the script.

### Manual acceptance script

Run this on a clean VM (or Windows Sandbox) after `ISCC` succeeds. It exercises
install, Start menu, every uninstall choice and the recordings guarantee. Keep
one PowerShell session open, because the later steps reuse `$rec`.

1. **Prepare a recording and a classic-app sentinel.**
   ```powershell
   $rec = 'D:\ferrous-uninstall-test\recordings'
   New-Item -ItemType Directory -Force $rec | Out-Null
   Set-Content (Join-Path $rec 'keep.mkv') 'sentinel'
   # Optional: point the app at $rec via Settings -> Recording -> folder,
   # then copy the same path into %APPDATA%\Ferrous Studio\settings.json
   # ("record":{"folder":"D:\\ferrous-uninstall-test\\recordings"}) before uninstalling.
   $classic = Join-Path $env:APPDATA 'Ferrous Studio\settings.json'
   if (-not (Test-Path $classic)) { New-Item -ItemType Directory -Force (Split-Path $classic) | Out-Null; Set-Content $classic '{"record":{"folder":"D:\\ferrous-uninstall-test\\recordings"}}' }
   ```
2. **Install** and check the shortcuts and Add/Remove entry.
   ```powershell
   Start-Process .\target\qt-package\FerrousStudio-Qt-1.1.6-Setup.exe
   # Start menu folder:
   Get-ChildItem "$env:APPDATA\Microsoft\Windows\Start Menu\Programs\Ferrous Studio Qt Preview"
   # Expect: Ferrous Studio Qt Preview.lnk, Third-Party Notices.lnk,
   #         Uninstall Ferrous Studio Qt Preview.lnk
   # Launch from the shortcut, then close it.
   ```
3. **Running guard.** With the shell open, run the installer and then the
   uninstaller: both must refuse with a message. Close the shell and confirm the
   uninstaller proceeds.
4. **Uninstall, keep everything.** Untick all six boxes, click **Remove selected
   and uninstall**.
   ```powershell
   Test-Path "$env:APPDATA\Ferrous\Ferrous Studio Qt Shell\dock-layout.json"  # True
   Test-Path "$env:APPDATA\Ferrous Studio\settings-presets.json"              # True if presets existed
   Test-Path (Join-Path $rec 'keep.mkv')                                      # True
   ```
5. **Reinstall, then defaults.** Reinstall, launch once, open the Browser dock
   (creates `webview2-profile`) and save a preset in Settings, then close. Leave
   settings/sign-in/presets unticked and caches/logs/temp ticked.
   ```powershell
   Test-Path "$env:APPDATA\Ferrous\Ferrous Studio Qt Shell\dock-layout.json"  # True (kept)
   Test-Path "$env:APPDATA\Ferrous\Ferrous Studio Qt Shell\webview2-profile"  # False
   Test-Path "$env:APPDATA\Ferrous Studio\settings.json"                      # True (classic)
   Test-Path (Join-Path $rec 'keep.mkv')                                      # True
   ```
6. **Reinstall, then select all.** Reinstall, launch once, open the Browser dock
   and save a preset, then close. Every path in the table is gone.
   ```powershell
   Test-Path "$env:APPDATA\Ferrous\Ferrous Studio Qt Shell"                   # False
   Test-Path "$env:APPDATA\Ferrous Studio\settings-presets.json"              # False
   Test-Path "$env:APPDATA\Ferrous Studio\settings.json"                      # True (classic is not ours)
   Test-Path "$env:APPDATA\Ferrous\data"                                      # True if egui data existed
   Test-Path (Join-Path $rec 'keep.mkv')                                      # True
   ```
7. **Cancel.** Reinstall, start the uninstaller, click **Cancel uninstall** on
   the data dialog: the program must still be installed and listed in Add/Remove.
8. **Silent keep.** Reinstall, launch once, close, then:
   ```powershell
   & "$env:LOCALAPPDATA\Programs\Ferrous Studio Qt Preview\unins000.exe" /VERYSILENT /CLEAN=0
   Test-Path "$env:APPDATA\Ferrous\Ferrous Studio Qt Shell\dock-layout.json"  # True
   Test-Path (Join-Path $rec 'keep.mkv')                                      # True
   ```
9. **Silent clean.** Reinstall, launch once, close, then:
   ```powershell
   & "$env:LOCALAPPDATA\Programs\Ferrous Studio Qt Preview\unins000.exe" /VERYSILENT /CLEAN=1
   Test-Path "$env:APPDATA\Ferrous\Ferrous Studio Qt Shell\dock-layout.json"  # False
   Test-Path "$env:APPDATA\Ferrous Studio\settings.json"                      # True (classic)
   Test-Path (Join-Path $rec 'keep.mkv')                                      # True
   ```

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
  `vc_redist.x64.exe` (about 19 MB). `FerrousQt.iss` excludes it from `{app}`:
  an all-users install offers it as a visible Runtime task, while a per-user
  install keeps a copy under `{app}\redist` and warns on the Ready page. If the
  release switches to `--no-compiler-runtime`, the installer's `HAVE_VCREDIST`
  branch disappears and the target machine must be provisioned separately.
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
- Wire `installer/FerrousQt.iss` into CI after this script: compile it, publish
  the setup EXE and its SHA-256, and run the manual acceptance script above on a
  clean VM. The shipping `installer/FerrousStudio.iss` still installs `..\dist\*`
  and does not include the Qt shell; when the Qt shell becomes the shipping
  shell, produce the Qt payload into a separate staging tree and add a second
  `[Files]` entry / define there, or make the Qt package the `dist` content. Keep
  Qt app-local under `{app}`, ship `licenses/`, and do not add runtime checks that
  prevent replacing Qt DLLs. The current `..\release` output path must not be
  reused by this script.
- Pin the Qt version and package hash in CI, cache the Qt install, and publish
  the Qt SBOM / source offer (`docs/QT-LICENSING.md`).
- Sign the exe/zip/installer as today; this script does not sign anything.
