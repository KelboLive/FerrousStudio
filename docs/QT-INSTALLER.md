# Qt preview installer

`installer/FerrousQt.iss` builds a testable Inno Setup installer for the Qt Quick
shell payload produced by `tools/package-qt.ps1`. It is deliberately separate
from the shipping egui installer (`installer/FerrousStudio.iss`) and is **not**
wired into the release workflow yet.

- Scope: preview/test builds only. Version name and Add/Remove entry say
  **Preview Build**.
- Payload: `target\qt-package\FerrousStudio-Qt` (folder and `-win64.zip`).
- Output: `target\qt-package\FerrousStudio-Qt-<version>-Setup.exe`.
- Never writes `release\`, `dist\` or `dist-redist\`.

## Build

Build/stage the Qt payload first (see `docs/QT-PACKAGING.md`):

```powershell
pwsh -File tools/package-qt.ps1 -SkipBuild
```

Inno Setup is **not** part of the repository. On this machine it is installed
machine-wide by winget (`winget list --id JRSoftware.InnoSetup` reports
`6.7.4`, source `winget`); the compiler is:

```text
C:\Program Files (x86)\Inno Setup 6\ISCC.exe
```

6.6 is the floor: the custom uninstall form uses the 4-argument
`CreateCustomForm` introduced in 6.6, and the virtual-camera code uses `IsAdmin`.
Compile from the repository root:

```powershell
& 'C:\Program Files (x86)\Inno Setup 6\ISCC.exe' /Q installer\FerrousQt.iss
```

`AppVersion` defaults to `1.1.6` when the define is omitted; pass
`/DAppVersion=<version>` for another version. The payload path can be
overridden with `/DQtPayload=<path>` (relative to the script when not
absolute). Because `target/` is git-ignored, neither the payload nor the
installer artifact is committed.

### Last local compile (current payload)

```text
ISCC /Q installer\FerrousQt.iss  ->  exit code 0, 43.3 s, no warnings
output : target\qt-package\FerrousStudio-Qt-1.1.6-Setup.exe
size   : 124,273,163 bytes (118.5 MB)
SHA-256: 45A23CB39498F28F1D86DE2C8A8729B41AD0E3439CBA6198F5D0658A7392739B
payload: ferrous_qt.exe 15,189,504 bytes, SHA-256 2B0D0049D4B848602F6D549BC94849279FFE08FE02CEABC006CBEC33C00A8ABF
         1,445 files / 390.27 MB (including vc_redist.x64.exe, 17.99 MB)
```

That hash is a local sample of one build, not a release checksum. The Setup is self-signed by the
owner decision of 2026-12-07 ([`SIGNING.md`](SIGNING.md), `PRODUCT-DECISIONS.md` #1); publish its
SHA-256 next to the download as well, because a self-signed certificate still warns on SmartScreen.

## The installer script, and what changed

The `[Files]` section copies the **whole staged folder** with one wildcard
(`Source: "{#QtPayload}\*"; Flags: ignoreversion recursesubdirs createallsubdirs`)
and excludes only `vc_redist.x64.exe`, `*.pdb`, `*.lib`, `*.exp` and `*.ilk`.
There is therefore no hand-written file list that can fall behind the payload:
every FFI/runtime the package stages is installed by construction.

What the compile-time guard adds is proof the payload is actually complete
before a Setup is produced. `installer/payload.files.iss` is generated from
`installer/payload.manifest.json` (54 entries: `ferrous_qt.exe`, all sixteen
`ferrous_*_ffi.dll`, `ffmpeg.exe`, `ferrous_vcam.dll`, `ferrous-obs-host.exe`,
`WebView2Loader.dll`, `kddockwidgets-qt62.dll`, the `com\kdab\dockwidgets` QML
module, the test VST3 bundle, `web\browser-home.html`, the Qt runtime/QML
anchors, every licence text and the notices). A missing file fails the compile
with its name, before any Setup is written.

Changes made while validating this payload:

- `installer/payload.files.iss` was **stale** versus the manifest (one
  `Qt6QuickEffects.dll` note still mentioned a removed `MultiEffect` use). It was
  regenerated with `pwsh -NoProfile -File tools/update-payload-files.ps1`;
  `tools/check-payload-parity.ps1` now passes (`54 files, 16 FFI DLLs,
  14 licences`, installer guard current, cmake/CI crate lists 16/16).
- No functional `.iss` change was needed. The install/uninstall paths, the vcam
  registration/unregistration, the shortcuts and the uninstall entry all match
  the current payload and shell code (checked against `ui-qt/main.cpp`,
  `ui-qt/profilestore.cpp`, `ui-qt/tiktokbridge.cpp`, `ui-qt/webviewhost.cpp`
  and `crates/ferrous-vcam-source/src/source.rs`).

If a future payload is staged somewhere else, change the **`QtPayload` define**
at the top of `installer/FerrousQt.iss` (default
`..\target\qt-package\FerrousStudio-Qt`) or pass `/DQtPayload=<path>`; do not
move the folder.

## What it installs

Default directory: `{autopf}\Ferrous Studio Qt Preview`. The installer is
`PrivilegesRequired=lowest`, so a normal install is **per-user** under
`%LOCALAPPDATA%\Programs\Ferrous Studio Qt Preview` with no elevation;
`/ALLUSERS` (or `PrivilegesRequiredOverridesAllowed=commandline`) elevates and
installs to `C:\Program Files\Ferrous Studio Qt Preview` instead.

Everything is app-local under `{app}`; no Qt DLL is placed in `System32` or a
machine-wide Qt location, so Qt stays replaceable (LGPLv3).

| Payload | Installed as |
|---|---|
| `ferrous_qt.exe` | main executable |
| `ferrous_ffi.dll` + the fourteen feature FFI DLLs (`tiktok`, `vst3`, `autotune`, `config`, `obsimport`, `preflight`, `diagnostics`, `migrate`, `filters`, `multiview`, `vertical`, `hotkeys`, `remote`, `remote_dispatch`) | Rust engine and bridges, loaded from `{app}` |
| `ferrous-obs-host.exe` | out-of-process OBS plugin host, beside the shell (needs a local OBS Studio 30-32) |
| `ferrous_vcam.dll` | Media Foundation virtual-camera source; inert until registered (below) |
| `ffmpeg.exe` | the pinned GPL build used for recording |
| `kddockwidgets-qt62.dll` | KDDockWidgets runtime |
| `Qt6*.dll`, `d3dcompiler_47.dll`, `dxcompiler.dll`, `dxil.dll`, `opengl32sw.dll` | app-local Qt runtime and software-GL fallback |
| `platforms\`, `imageformats\`, `iconengines\`, `tls\`, `networkinformation\`, `generic\`, `styles\`, `qmltooling\`, `translations\` | Qt plugins and QML tooling |
| `qml\` | Qt Quick / Controls / Effects / Dialogs QML modules |
| `com\kdab\dockwidgets\` | KDDockWidgets QML module (`qmldir`, QML, plugin, qmltypes) |
| `web\browser-home.html` | Browser dock home page |
| `vst3-plugins\FerrousTestGain.vst3\` | workspace test effect for the VST3 dock |
| `licenses\`, `THIRD-PARTY-NOTICES.md`, `LICENSE` | licence/notice texts |

Shortcuts:

- Start menu: application, **Third-Party Notices** (Notepad), uninstaller.
- Desktop: optional icon (task, checked by default).
- No firewall rule, WebView2 bootstrap, service, file association or machine-wide
  runtime is added. The preview does not include the egui app's Ferrous Link
  firewall task.

Uninstall removes the files Inno installed, including Qt/KDDW DLLs. That is
intentional: user-replaced Qt DLLs are also removed, and no runtime hash or
signature check prevents replacement. Nothing is marked
`uninsneveruninstall`.

## Install, launch and uninstall evidence

Run on 2026-12-07 against the current staged payload, on Windows 11
(10.0.26200), with no Ferrous shell running (checked with `Get-Process
ferrous_qt` before the install and before the uninstall; the single-instance
lock is shared with the verification runs).

Silent install into a temporary directory, default tasks (desktop icon and
virtual camera selected):

```powershell
Start-Process 'target\qt-package\FerrousStudio-Qt-1.1.6-Setup.exe' -Wait -PassThru `
  -ArgumentList '/VERYSILENT','/SUPPRESSMSGBOXES','/NORESTART',
                '/DIR="C:\Users\Administrator\AppData\Local\Temp\ferrous-install-test"',
                '/LOG="C:\Users\Administrator\AppData\Local\Temp\ferrous-install-test-setup.log"'
```

Result: **exit 0**. 1,446 files / 377.0 MB in the target directory — the 1,444
payload files the installer keeps (all 1,445 staged files minus the root
`vc_redist.x64.exe`) plus `unins000.exe` and `unins000.dat`. Every checked file
was present: `ferrous_qt.exe`, all fifteen FFI DLLs (`ferrous_autotune_ffi.dll`
included), `ferrous_vcam.dll`, `ferrous-obs-host.exe`, `ffmpeg.exe`,
`kddockwidgets-qt62.dll`, `WebView2Loader.dll`,
`com\kdab\dockwidgets\{qmldir,kddockwidgetsplugin.dll,kddockwidgets.qmltypes}`,
`vst3-plugins\FerrousTestGain.vst3\Contents\x86_64-win\FerrousTestGain.vst3`,
`web\browser-home.html`, `platforms\qwindows.dll`, `Qt6Core/Quick/QuickEffects`,
`qml\QtQuick\{Effects,Dialogs}\qmldir`, every `licenses\*` text,
`THIRD-PARTY-NOTICES.md` and `LICENSE`.

Shortcuts and registration:

| Check | Result |
|---|---|
| Start menu `Ferrous Studio Qt Preview` | 3 shortcuts: app, Third-Party Notices, Uninstall |
| Desktop icon | created (default task) |
| Add/Remove entry | `Ferrous Studio Qt Preview 1.1.6 (Preview Build)`, `DisplayVersion=1.1.6`, `DisplayIcon`/`InstallLocation` = the install dir, `UninstallString` = `…\unins000.exe` (HKCU, per-user) |
| `vc_redist.x64.exe` in `{app}` or `{app}\redist` | absent — correct: the VC++ 2015-2022 x64 runtime is installed on this PC, so `NeedsVcRuntime` was false and only the `{tmp}` staging copy was used and deleted |
| Virtual camera CLSID | `HKLM\Software\Classes\CLSID\{93AC3189-…}\InprocServer32` → `…\ferrous-install-test\ferrous_vcam.dll`, `ThreadingModel=Both`; install log: `Virtual camera registered: …` |

Launch of the installed executable, with a throwaway profile (`APPDATA`,
`LOCALAPPDATA`, `TEMP`, `TMP`, `FERROUS_QT_PROFILE_DIR` and `FERROUS_CONFIG_DIR`
all under `%TEMP%\ferrous-launch-test`, `QT_ASSUME_STDERR_HAS_CONSOLE=1`) and
`--quit-after 10000` so the process exits by itself:

```text
pid 5140, alive after 7 s
modules loaded from C:\Users\Administrator\AppData\Local\Temp\ferrous-install-test:
  ferrous_qt.exe, ferrous_ffi.dll, ferrous_tiktok_ffi.dll, ferrous_vst3_ffi.dll,
  ferrous_autotune_ffi.dll, ferrous_config_ffi.dll, ferrous_obsimport_ffi.dll,
  ferrous_preflight_ffi.dll, ferrous_diagnostics_ffi.dll, ferrous_migrate_ffi.dll,
  ferrous_filters_ffi.dll, ferrous_multiview_ffi.dll, ferrous_vertical_ffi.dll,
  ferrous_hotkeys_ffi.dll, ferrous_remote_ffi.dll, ferrous_remote_dispatch_ffi.dll,
  kddockwidgets-qt62.dll, Qt6Core.dll, platforms\qwindows.dll
render thread: stopped after 496 frames (0 skipped)
process exited by itself, exit code 0
profile written under the temp profile: active.json, profile-state.json,
  profiles\Default.json, AppData\Local\Ferrous\logs\ferrous-studio.log
```

No process was left running (`Get-Process ferrous_qt` empty afterwards), so the
single-instance lock was released without a kill.

Silent uninstall:

```powershell
Start-Process '…\ferrous-install-test\unins000.exe' -Wait -PassThru `
  -ArgumentList '/VERYSILENT','/SUPPRESSMSGBOXES','/NORESTART',"/LOG=`"…\ferrous-uninstall-test.log`""
```

Result: **exit 0**, and all of the following are gone afterwards:

| Check | Result |
|---|---|
| Install directory | removed |
| Add/Remove key `…\Uninstall\{2720589E-…}_is1` | removed (log: `Deleting registry key: HKEY_CURRENT_USER\…`) |
| Start menu group | removed |
| Desktop icon | removed |
| Virtual camera CLSID | removed (log: `Virtual camera unregistered: …\ferrous_vcam.dll`) |
| User data | kept, as `/VERYSILENT` defaults to `/CLEAN=0`; the launch used only the temp profile, so nothing was removed from the real profile |

## Virtual camera: elevation caveat

`ferrous_vcam.dll` is a **Media Foundation camera source** (a COM in-proc
server), not a DirectShow filter. `DllRegisterServer` writes
`HKLM\Software\Classes\CLSID\{93AC3189-7309-4939-A983-6883CEE48652}`
(`InprocServer32` + `ThreadingModel=Both` + the friendly name) because the
Windows Frame Server (a service) loads the DLL; there is no HKCU equivalent.
This is the same machine-wide registration the classic app makes from
**Tools → Install Virtual Camera** (`ferrous_vcam::win::install` →
`ShellExecuteW("runas", "regsvr32")`).

The installer offers the registration as a task (`Register the virtual
camera`, currently default on, hidden on Windows 10 because `MFCreateVirtualCamera` needs
build 22000). Owner decision 2026-12-07 (`PRODUCT-DECISIONS.md` #7): the task becomes **opt-in**
(`unchecked`), because registration is machine-wide and needs elevation; the `.iss` change is on the
lane's patch list and is not applied in this tree yet. After the files are copied it runs
`regsvr32 /s "<app>\ferrous_vcam.dll"`; declining the elevation prompt leaves
the rest of the install complete with a message. The uninstaller unregisters at
`usUninstall` (before the DLL is deleted) and only when the CLSID points at
**this** install's copy.

What this machine could and could not prove:

- The session used for the test is **elevated** (High integrity, local
  Administrator). The silent install therefore took `RegisterVcam`'s
  `IsAdmin` branch: `regsvr32` ran without a prompt, registered the camera, and
  the uninstaller removed the CLSID (log lines quoted above). The registration
  was attempted **with elevation**, not without it.
- The non-elevated path was not exercised: `RegisterVcam` is coded to log
  `Skipping virtual camera registration: a per-user silent install cannot
  elevate` and continue, and `UnregisterVcam` mirrors it. A **clean,
  non-elevated VM must prove that skip** (and the interactive one-prompt
  `ShellExecute("runas")` path).
- One CLSID means one owner. Installing the preview over a classic install
  repoints the camera at the preview's DLL; uninstalling the preview then
  removes that registration (it does not record the previous value). Re-run the
  classic app's **Tools → Install Virtual Camera** afterwards. A clean VM with
  the classic app installed must prove this round-trip.
- Manual registration for a portable/unregistered install (same command the
  installer runs), from an elevated prompt:
  `regsvr32 /s "<folder>\ferrous_vcam.dll"`.
- `ferrous-obs-host.exe` needs no registration: it is spawned per `obs_plugin`
  source and loads a local OBS Studio's `libobs`.

## Coexistence with the classic egui app

The Qt preview can be installed and run next to the shipping egui build:

| | Shipping egui | Qt preview |
|---|---|---|
| AppId | `{6B3E1F52-6A51-4C7B-9D8E-F3A0C2B4E117}` | `{2720589E-DD6C-4DEA-868B-F4699D22A6DF}` |
| Install dir | `{autopf}\Ferrous Studio` | `{autopf}\Ferrous Studio Qt Preview` |
| Executable | `Ferrous Studio.exe` | `ferrous_qt.exe` |
| Start menu group | `Ferrous Studio` | `Ferrous Studio Qt Preview` |
| Add/Remove entry | `Ferrous Studio` | `Ferrous Studio Qt Preview … (Preview Build)` |
| Uninstaller | its own | its own |

Both shells share the engine Rust code but not installed files, registration or
shortcuts, so installing, upgrading or uninstalling one does not touch the
other's program files.

### Shared `%APPDATA%\Ferrous` caveat

The Qt shell's `QStandardPaths::AppDataLocation` is
`%APPDATA%\Ferrous\Ferrous Studio Qt Shell` (`main.cpp` sets organization
`Ferrous` and application name `Ferrous Studio Qt Shell`). The classic app also
has data under `%APPDATA%\Ferrous` (for example `data\app.ron`), while its
settings/caches live under `%APPDATA%\Ferrous Studio` and
`%LOCALAPPDATA%\Ferrous Studio`.

The Qt uninstaller therefore deletes **only**
`%APPDATA%\Ferrous\Ferrous Studio Qt Shell` and
`%LOCALAPPDATA%\Ferrous\Ferrous Studio Qt Shell`, never the shared
`%APPDATA%\Ferrous` parent while the classic app still has data in it. It
removes `%APPDATA%\Ferrous` and `%LOCALAPPDATA%\Ferrous` only when they are
empty after the ticked files are gone (`RemoveDir` leaves non-empty folders
alone).

Known interaction, not changed here: the shipping egui uninstaller removes the
whole `%APPDATA%\Ferrous` folder as legacy cleanup, so uninstalling **egui** and
choosing to remove its data also deletes the Qt preview's
`Ferrous Studio Qt Shell` folder. Uninstalling the Qt preview does not remove
egui data.

## Uninstall and user-data cleanup

The uninstaller shows a **six-choice data dialog**; the authoritative path table
lives in `docs/QT-PACKAGING.md` (this section summarizes it).

| Choice | Default | Removes |
|---|---|---|
| Settings, profiles and dock layout | keep | Qt shell layout, `active.json`, `profile-state.json`, `profiles\` and `collections\`, lock, and the settings key |
| Sign-in state | keep | TikTok session and VST3 state files |
| Presets and templates | keep | settings/filter preset files (shared with the classic app) |
| Caches | remove | WebView2 profile, Qt local data, VST3 cache |
| Logs and crash reports | remove | classic logs/crash dumps and the engine log (`%LOCALAPPDATA%\Ferrous\logs\ferrous-studio*.log`) |
| Temporary scratch | remove | `%TEMP%\ferrous-qt-*`, autotune temp |

`Cancel uninstall` aborts before anything is removed. Silent uninstall keeps
data by default (`/VERYSILENT`); `/CLEAN=1` removes the enumerated paths.

**Never deleted:** any recording folder, `record.folder`, replay clips, or
anything under the user's Videos folder; the classic app's data; or a
`%APPDATA%\Ferrous` / `%LOCALAPPDATA%\Ferrous` parent that is still non-empty.

## Visual C++ runtime

`windeployqt` was run under `vcvars64.bat`, so the payload contains
`vc_redist.x64.exe` (17.99 MB on this build). The installer handles it
conservatively:

- The redist is **not** installed into `{app}`. It is staged to `{tmp}` only when
  the wizard task runs, then deleted.
- A **Runtime:** task appears only in the interactive wizard and only when
  `NeedsVcRuntime` reports the x64 2015-2022 runtime missing. The check reads the
  `HKLM64\SOFTWARE\Microsoft\VisualStudio\14.0\VC\Runtimes\x64` `Installed`
  DWORD, not a file under `{sys}`: every per-user install runs 32-bit mode, so a
  `FileExists` check would be redirected to SysWOW64 and could report the x86
  runtime as complete.
- The task is checked by default for interactive installs, but it is a visible
  choice. Silent/unattended installs never run `vc_redist`; a per-user install
  with the runtime missing keeps `{app}\redist\vc_redist.x64.exe` and the Ready
  page explains how to run it. On this PC the runtime was present, so no
  `redist` folder was created.
- If the payload has no `vc_redist.x64.exe` (for example after adding
  `--no-compiler-runtime` to `package-qt.ps1`), the installer still compiles via
  the `HAVE_VCREDIST` guard and simply omits the task. The release then depends
  on the target machine having the runtime.

**WebView2** (Browser dock only) is not bundled; the Ready page adds a
non-blocking note when the Evergreen runtime registration is absent.

## What a clean VM must still prove

This machine is a developer box with Qt, the KDDW build tree, the VC++ runtime,
WebView2 and an elevated console. A clean Windows 10/11 VM (or Windows Sandbox)
must still show:

1. **Per-user install from Explorer** (no elevation): every file, the three
   Start-menu shortcuts, the desktop task, the Add/Remove entry, and the
   non-elevated vcam behaviour (one UAC prompt when ticked; log-only skip in a
   silent run).
2. **`/ALLUSERS` install**: Program Files location, HKLM/Add-Remove entry, no
   UAC prompt for vcam, VC++ task offered when the runtime is missing.
3. **Missing VC++ runtime**: `{app}\redist\vc_redist.x64.exe` present, Ready-page
   note, and no launch offer until it is installed.
4. **Missing WebView2**: the Ready-page note, and the shell still starts.
5. **Windows 10**: the vcam task is hidden and the Ready page says why.
6. **KDDW QML from the payload**: this development `ferrous_qt.exe` still
   contains the compile-time `KDDW_QML_IMPORT_DIR` fallback
   (`D:/build/kddw`), so the staged `com\kdab\dockwidgets` is proven present but
   not proven *used*. A clean machine has no fallback and must load the staged
   module (the shell should start with no "module … is not installed").
7. **Uninstall dialog**: all six choices, Cancel, and `/VERYSILENT /CLEAN=1`;
   confirm recordings and the classic app's data survive (see the manual
   acceptance script in `docs/QT-PACKAGING.md`).
8. **Running guard**: install and uninstall must refuse while either shell runs.
9. **Coexistence**: install both shells, run both, uninstall each and confirm
   the other is unaffected (including the `%APPDATA%\Ferrous` caveat above).
10. **Self-signed Setup**: before the certificate is trusted, SmartScreen warns and
    the publisher is unknown; after trusting the published `.cer`, Properties
    reads `Valid` with `CN=Ferrous Studio (Kelbo Live)`, and SmartScreen may still
    warn. Publish the SHA-256 either way (`docs/SIGNING.md`).

## Remaining CI and signing work

Not done here, and required before this can be a published preview:

1. **CI job** after the Qt packaging step: run `ISCC /DAppVersion=<version>
   installer/FerrousQt.iss`, upload
   `target/qt-package/FerrousStudio-Qt-<version>-Setup.exe` plus its SHA-256.
   Keep this job separate from the egui `Package`/release job. Use the absolute
   ISCC path or add its directory to the job's `PATH` (the installer itself
   never edits the machine's `PATH`).
2. **Signing: implemented, opt-in** (`docs/SIGNING.md`). `pwsh -File
   tools/package-qt.ps1 -Sign` signs `ferrous_qt.exe`, all fifteen
   `ferrous_*_ffi.dll`, `ferrous_vcam.dll` and `ferrous-obs-host.exe` before the
   zip; compile the Setup from that payload, then sign it **after** ISCC with
   `pwsh -File tools/ferrous-sign.ps1 Sign -SetupOnly`. The script deliberately
   has no `SignTool=` directive (an undefined sign tool aborts an unsigned
   compile, measured ISCC exit 2) and does not sign the uninstaller Inno
   generates. Leave Qt/KDDockWidgets/WebView2Loader DLLs as shipped; never
   hash-lock or anti-tamper them. Publish SHA-256 for the installer and zip
   rather than signing the zip itself. A self-signed certificate still warns on
   SmartScreen: do not describe the build as reputation-signed.
3. **Clean-machine run** of the checklist above.
4. **Qt pin/SBOM/source offer:** pin the Qt version and package hash, publish the
   SBOM and the Qt corresponding-source offer (see `docs/QT-LICENSING.md`).
5. **Sign/notarise policy for the ZIP:** the portable zip remains separate from
   this installer and is not Authenticode-signable; sign the contained binaries
   and publish checksums.
