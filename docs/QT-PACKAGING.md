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

Signing is **opt-in** (default off, so unsigned dogfood builds keep working):

```powershell
pwsh -File tools/package-qt.ps1 -SkipBuild -Sign
```

`-Sign` signs the staged `ferrous_qt.exe`, every `ferrous_*.dll` (the FFI DLLs
and `ferrous_vcam.dll`) and `ferrous-obs-host.exe` after `windeployqt` and
**before** the zip, then verifies each one. The Setup is signed separately,
after ISCC. This is the self-signed certificate from `tools/ferrous-sign.ps1`;
it is tamper evidence and gives a publisher name on machines that trust the
certificate, but it does **not** remove SmartScreen. Read
[`SIGNING.md`](SIGNING.md) before enabling it, and do not enable it on a build
machine that cannot answer the certificate store's confirmation dialogs.

Before zipping, the script runs `tools/check-payload.ps1` against the staged
folder. Run that audit alone against any payload with:

```powershell
pwsh -NoProfile -File tools/check-payload.ps1 `
  -PayloadDir target\qt-package\FerrousStudio-Qt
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
| `-Sign` | off (unsigned dogfood build) |
| `-SignThumbprint` | the thumbprint in the metadata beside the self-signed PFX |
| `-TimestampUrl` | `http://timestamp.digicert.com` |
| `-SignAllowUntrusted` | off (strict: every signed file must verify `Valid`) |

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

## What ships, and the one list that says so

The payload list lives in **`installer/payload.manifest.json`**. It is the single
source of truth for every file the Qt shell ships:

- the executable, the fifteen FFI DLLs (`ferrous_ffi` plus fourteen feature
  bridges), `ferrous_vcam.dll`, `ferrous-obs-host.exe`, `WebView2Loader.dll`,
  `kddockwidgets-qt62.dll` and `ffmpeg.exe`;
- the KDD DockWidgets QML module, the bundled browser home page and the test
  VST3 bundle;
- the Qt runtime/QML anchors windeployqt must have deployed (`Qt6Core.dll`,
  `Qt6Quick.dll`, `Qt6QuickEffects.dll`, `platforms\qwindows.dll`,
  `qml\QtQuick\Effects`, `qml\QtQuick\Dialogs`, ...);
- every licence and notice text, with the component each one covers.

Each entry records who stages it (`package-qt` or `windeployqt`), where it comes
from, and which licence ids apply. `tools/package-qt.ps1` stages exactly the
`package-qt` entries: a manifest entry with no source resolver fails before the
staging folder is created, and a staged DLL that is not in the manifest fails
the audit. There is no second copy of the staging list in the script.

Editing the manifest:

```powershell
# 1. edit installer/payload.manifest.json
# 2. regenerate the installer's compile-time guard (checked in)
pwsh -NoProfile -File tools/update-payload-files.ps1
# 3. prove the derived copies still agree
pwsh -NoProfile -File tools/check-payload-parity.ps1
```

`installer/payload.files.iss` is generated from the manifest because Inno Setup
cannot parse JSON at compile time. It is a build artefact, not a second list:
`tools/check-payload-parity.ps1` fails when its bytes differ from the manifest.

### The copies that remain, and why

| File | What it holds | State |
|---|---|---|
| `ui-qt/CMakeLists.txt` | post-build copies next to the **development** exe, so `ui-qt\build\ferrous_qt.exe` runs without packaging | out of this task's file set (UI work owns it); `check-payload-parity.ps1` compares its fifteen FFI destinations with the manifest and fails on drift |
| `.github/workflows/qt.yml` | the `-p` crate build/test lists and two snapshot `$required` arrays | the crate lists are checked against the manifest; the snapshot arrays are reported as warnings (they omit `ferrous_vcam.dll`, `ferrous-obs-host.exe` and `ffmpeg.exe`). The workflow is outside this task's file set |

`ferrous_qt.exe`, `kddockwidgets-qt62.dll`, `WebView2Loader.dll`, the KDDW QML
module, `ffmpeg.exe`, `ferrous_vcam.dll`, `ferrous-obs-host.exe` and the licence
texts are not FFI DLLs, so the CMake and CI lists never covered them. The
manifest does.

## What the script stages beyond windeployqt

`windeployqt --release --qmldir ui-qt` handles Qt DLLs, plugins (including
`platforms\qwindows.dll`), the `qml/` tree and `vc_redist.x64.exe` when it runs
under `vcvars64.bat`. The manifest's `package-qt` entries cover the rest:

- `kddockwidgets-qt62.dll` (from the KDDW build/install `bin/`);
- KDDW's `com/kdab/dockwidgets` QML module (qmldir, QML files, plugin DLL,
  qmltypes) copied as a directory;
- `ferrous_ffi.dll` and the fourteen feature FFI DLLs from `target\release`;
- `WebView2Loader.dll` from the `ui-qt` build directory;
- `ffmpeg.exe` (the pinned GPL build; `ffprobe` is test-only and is not staged),
  resolved from `-FfmpegPath`, `FFMPEG_BIN`, `dist\ffmpeg.exe` or `PATH`, plus
  `licenses/ffmpeg-LICENSE.txt` (from `FFMPEG_LICENSE`, `dist\ffmpeg\LICENSE.txt`
  or the repository's canonical GPL-3.0 text — it is required, not optional);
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
- the licence index and texts under `licenses/`, `THIRD-PARTY-NOTICES.md` and
  `LICENSE`.

The KDDW `.exp`, `.lib`, `.pdb` and `.ilk` files from the build tree are not
shipped, and the audit rejects them anywhere in the payload.

## Verification

### Payload audit (`tools/check-payload.ps1`)

The audit runs before the zip and fails the package, naming the file and the
reason, when:

- a manifest file is missing, empty or a directory (including the Qt/QML files
  windeployqt was supposed to deploy);
- the payload contains `*.pdb`, `*.lib`, `*.exp`, `*.ilk`, or a `verify`/
  `obj`/`CMakeFiles`/`.rcc` directory;
- a DLL is neither in the manifest nor matched by an `allowedDllRules` entry.
  The allowed rules are the Qt runtime (`Qt6*.dll`), Qt plugin directories,
  QML module plugins, the RHI/D3D compiler DLLs and the MSVC runtime. Anything
  else — a stray `ferrous_*` DLL, an SDK DLL, an old build artefact — fails;
- `ferrous_qt.exe`, every staged `ferrous_*_ffi.dll`, `ferrous_vcam.dll` or
  `ferrous-obs-host.exe` imports a DLL that is neither beside the shell nor in
  `%SystemRoot%\System32`. API-set contracts (`api-ms-win-*`, `ext-ms-*`) are
  treated as system-provided. Imports are read with `dumpbin /dependents` when
  MSVC tools are on PATH, otherwise with `llvm-readobj --coff-imports`;
- a GPL-only Qt module (Charts, Quick3D, Graphs, Virtual Keyboard, Timeline,
  Lottie) is staged;
- a bundled component's licence text is missing or truncated, or the text does
  not match its name (Qt LGPL/GPL, KDDockWidgets GPL-2.0/3.0, FFmpeg GPL).

The audit prints the file count, total size and every DLL before it passes, so
the payload numbers are reproduced in the packaging log rather than quoted from
memory. Example from a 6.8.3 build:

```text
files   : 1439 (377.5 MB)
DLLs    : 105
install : ferrous_vcam.dll -> regsvr32 (installer, machine-wide)
licences: 13 declared
payload check passed: manifest complete, no undeclared DLL, imports resolved, licences present.
```

### Staged process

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

Before compiling, Inno Setup runs the guards in `installer/payload.files.iss`,
generated from `installer/payload.manifest.json` by
`tools/update-payload-files.ps1`. That covers `ferrous_qt.exe`, `ffmpeg.exe`,
all fifteen FFI DLLs, `ferrous_vcam.dll`, `ferrous-obs-host.exe`,
`WebView2Loader.dll`, `kddockwidgets-qt62.dll`, the `com\kdab\dockwidgets` QML
module (`qmldir` + plugin + qmltypes), `qml\QtQuick\Dialogs`,
`qml\QtQuick\Effects`, `platforms\qwindows.dll`, the Qt runtime DLLs, every
licence text, `THIRD-PARTY-NOTICES.md` and `LICENSE`. A stale
`target\qt-package` fails the compile with the missing file named (exit code 2),
instead of producing an installer that cannot start on a clean machine.
`tools/check-payload-parity.ps1` fails when the include and the manifest drift;
there is no hand-written `FileExists` list in the `.iss` any more.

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
  `regsvr32 /s "<app>\ferrous_vcam.dll"` after the files are copied. It is hidden
  on Windows 10: `MFCreateVirtualCamera` needs build 22000 (Windows 11), and the
  Ready page says so instead of writing a registration nothing can load. An
  `/ALLUSERS` setup is already elevated and registers without a prompt; a
  per-user setup raises one `ShellExecute("runas")` prompt, and declining it
  leaves the install complete with a note. A silent per-user setup does not
  elevate unless it is already running elevated (an admin console counts):
  otherwise pass `/TASKS=vcam` to an elevated (or `/ALLUSERS`) run, or run the
  command above as administrator later.
- The uninstaller unregisters at `usUninstall` (before the DLL is removed), and
  only when the CLSID points at **this** install's copy. There is one
  machine-wide CLSID, so installing the preview over a classic install repoints
  it at the preview's DLL, and uninstalling the preview then removes it (the
  installer does not record the previous value). The Ready page warns when a
  different Ferrous copy owns the CLSID, and the classic app's **Tools → Install
  Virtual Camera** restores it.
- A silent per-user uninstall cannot elevate and logs instead of prompting.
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
| Settings, profiles and dock layout | off | `%APPDATA%\Ferrous\Ferrous Studio Qt Shell\dock-layout.json`, `active.json`, `profile-state.json`, `profiles\*.json`, `collections\*.json`, `qt-shell.lock`; `HKCU\Software\Ferrous\Ferrous Studio Qt Shell` (QSettings readouts) |
| Sign-in state | off | `%APPDATA%\Ferrous\Ferrous Studio Qt Shell\tiktok.json`; `…\tiktok.session`; `…\vst3-state.json` |
| Presets and templates | off | `%APPDATA%\Ferrous Studio\settings-presets.json`; `…\filter-presets.json`; their `.tmp` half-writes |
| Caches | **on** | `%APPDATA%\Ferrous\Ferrous Studio Qt Shell\webview2-profile\`; `%LOCALAPPDATA%\Ferrous\Ferrous Studio Qt Shell\`; `%APPDATA%\Ferrous Studio\vst3-cache.json` |
| Logs and crash reports | **on** | `%APPDATA%\Ferrous Studio\ferrous-studio.log`; `…\ferrous-studio.previous.log`; `…\native-crash.txt`; `…\crash-*.txt`; the engine log `%LOCALAPPDATA%\Ferrous\logs\ferrous-studio.log` and its `.1`–`.3` rotations |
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
  `LGPL-3.0-only.txt`. The script prefers `-QtLicenseDir`, then the Qt install
  tree, then the repository's `licenses/`, and only downloads from `gnu.org` as
  a last resort. For an offline/reproducible CI run, put the texts in the Qt
  prefix's `LICENSES/` directory or pass `-QtLicenseDir`.
- **FFmpeg licence text.** `licenses/ffmpeg-LICENSE.txt` is required now; the
  resolver uses `FFMPEG_LICENSE`, then `dist\ffmpeg\LICENSE.txt`, then the
  repository's canonical `licenses/GPL-3.0-only.txt`. The corresponding-source
  offer ships as `licenses/FFmpeg-SOURCE.txt`. A payload with `ffmpeg.exe` and
  no GPL text fails the audit.
- **KDDockWidgets licence is a pointer.** Its `LICENSE.txt` names the GPLv2/GPLv3
  texts in `LICENSES/`; the manifest requires those texts too, not just the
  411-byte pointer file.
- **Undeclared DLL.** If the audit reports one, it is either a new runtime
  component (add it to the manifest with a licence) or a stray build artefact
  (remove it from the source folder). Do not add a broad `allowedDllRules`
  pattern to silence it.
- **Import not resolvable.** The message names the importing file and the
  missing import. If the import is a system DLL, run the check on a machine with
  the VC++ 2015-2022 runtime installed (the installer handles a clean machine
  with `vc_redist.x64.exe`). If it is a payload DLL, it is missing from the
  manifest or from the stage list.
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
  `VirtualKeyboard`). **Partly done:** `tools/package-qt.ps1` now runs
  `tools/check-payload.ps1`, which covers all of that plus the import closure
  and undeclared DLLs. What remains is wiring the CI step to the checker output
  instead of its own `$required` snapshot list.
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
- **Signing is opt-in and local** (`-Sign`, `docs/SIGNING.md`). The zip must be
  built after signing, which is what `-Sign` does; the Setup is signed after
  ISCC (`pwsh -File tools/ferrous-sign.ps1 Sign -SetupOnly`), never inside the
  installer script. CI does not sign: no PFX in the tree, and an undefined
  `SignTool=` in `FerrousQt.iss` aborts even an unsigned compile.

## Signing (opt-in)

The packaging step and the certificate tool are separate on purpose:

```powershell
pwsh -File tools/package-qt.ps1 -SkipBuild -Sign   # staged exe/DLLs, before the zip
ISCC /DAppVersion=1.1.6 installer/FerrousQt.iss    # embeds the signed copies
pwsh -File tools/ferrous-sign.ps1 Sign -SetupOnly   # the Setup, after ISCC
pwsh -File tools/ferrous-sign.ps1 Verify            # per-file status; exit 1 on failure
```

What `-Sign` covers: `ferrous_qt.exe`, `ferrous_ffi.dll`, the fourteen feature
`ferrous_*_ffi.dll`, `ferrous_vcam.dll` and `ferrous-obs-host.exe`. Not covered:
Qt/KDDockWidgets/WebView2Loader (upstream; LGPLv3 replaceability), `ffmpeg.exe`
(third-party GPLv3, hash published), and the zip itself (not
Authenticode-signable). The uninstaller Inno generates is also unsigned: signing
the Setup does not sign `unins000.exe`.

Verification is strict by default: every file must read `Valid` with
`Get-AuthenticodeSignature`, which requires the self-signed certificate to be
trusted on the build machine (`tools/ferrous-sign.ps1 Trust`). A build PC that
has not trusted it can pass `-SignAllowUntrusted` (signed by the expected
certificate, untrusted chain; an unsigned or tampered file still fails).

Self-signing does not remove SmartScreen: the warning is reputation-based and a
self-signed certificate has none. The published SHA-256 remains the tester's
check. Full decision, limits, rotation and the tester trust one-liner:
[`SIGNING.md`](SIGNING.md).
