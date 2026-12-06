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

Then compile from the repository root with Inno Setup 6.6 or newer (the custom
uninstall form uses the 4-argument `CreateCustomForm` introduced in 6.6):

```powershell
ISCC /DAppVersion=1.1.6 installer/FerrousQt.iss
```

`AppVersion` defaults to `1.1.6` if the define is omitted. The payload path can
be overridden with `/DQtPayload=<path>`; it is relative to the script when not
absolute. Because `target/` is git-ignored, neither the payload nor the
installer artifact is committed.

Verified locally on 2026-12-03 with Inno Setup 6.7.4:

```text
Successful compile (18.718 sec)
D:\Kelbo AI Dashboard Projects\FerrousStudio\target\qt-package\FerrousStudio-Qt-1.1.6-Setup.exe
61,208,761 bytes (58.4 MB)
SHA-256 3424AED44C74575417F6F1A65E70938C0B13F0DB9F1A0B7284D50FE836A7E0DF
```

That hash is a local sample, not a release checksum. The installer was **not**
run, so nothing was installed or registered on this machine.

## What it installs

Default directory: `{autopf}\Ferrous Studio Qt Preview`. The installer is
`PrivilegesRequired=lowest`, so a normal install is **per-user** under
`%LOCALAPPDATA%\Programs\Ferrous Studio Qt Preview` with no elevation;
`/ALLUSERS` (or `PrivilegesRequiredOverridesAllowed=commandline`) elevates and
installs to `C:\Program Files\Ferrous Studio Qt Preview` instead.

Everything is app-local under `{app}`; no Qt DLL is placed in `System32` or a
machine-wide Qt location.

| Payload | Installed as |
|---|---|
| `ferrous_qt.exe` | main executable |
| `ferrous_ffi.dll` | Rust engine bridge |
| `kddockwidgets-qt62.dll` | KDDockWidgets runtime |
| `Qt6*.dll`, `d3dcompiler_47.dll`, `dxcompiler.dll`, `dxil.dll`, `opengl32sw.dll` | app-local Qt runtime and software-GL fallback |
| `platforms\`, `imageformats\`, `iconengines\`, `tls\`, `networkinformation\`, `generic\`, `qmltooling\` | Qt plugins and QML debug tooling |
| `qml\` | Qt Quick / Controls / Effects QML modules |
| `com\kdab\dockwidgets\` | KDDockWidgets QML module (`qmldir`, QML, plugin, qmltypes) |
| `licenses\` | Qt LGPL-3.0/GPL-3.0 texts, KDDockWidgets licence/notices |
| `THIRD-PARTY-NOTICES.md`, `LICENSE` | notice and GPL-3.0 text |
| `translations\` | Qt translation catalogs deployed by `windeployqt` |

Shortcuts:

- Start menu: application, **Third-Party Notices**, uninstaller.
- Desktop: optional icon (task, checked by default).
- No firewall rule, WebView2 bootstrap, service, file association or machine-wide
  runtime is added. The preview does not include the egui app's Ferrous Link
  firewall task.

Uninstall removes the files Inno installed, including Qt/KDDW DLLs. That is
intentional: user-replaced Qt DLLs are also removed, and no runtime hash or
signature check prevents replacement. Nothing is marked
`uninsneveruninstall`.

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
`%APPDATA%\Ferrous\Ferrous Studio Qt Shell` because `main.cpp` sets
organization `Ferrous` and application name `Ferrous Studio Qt Shell`. The
classic app's existing data lives under `%APPDATA%\Ferrous` as well (for example
`data\app.ron`), while its settings/caches are under `%APPDATA%\Ferrous Studio`
and `%LOCALAPPDATA%\Ferrous Studio`.

The Qt uninstaller therefore deletes **only**
`%APPDATA%\Ferrous\Ferrous Studio Qt Shell` and
`%LOCALAPPDATA%\Ferrous\Ferrous Studio Qt Shell`, never the shared
`%APPDATA%\Ferrous` parent while the classic app still has data in it. The
script does remove `%APPDATA%\Ferrous` and `%LOCALAPPDATA%\Ferrous` **when they
are empty** after the ticked files are gone (`RemoveDir` leaves non-empty
folders alone).

Known interaction, not changed here: the shipping egui uninstaller removes the
whole `%APPDATA%\Ferrous` folder as legacy cleanup. Uninstalling **egui** and
choosing to remove its data will therefore also delete the Qt preview's
`Ferrous Studio Qt Shell` folder. Uninstalling the Qt preview does not remove
egui data.

## Uninstall and user-data cleanup

The uninstaller shows a **six-choice data dialog**; the authoritative path table lives in
`docs/QT-PACKAGING.md` (this section summarizes it).

| Choice | Default | Removes |
|---|---|---|
| Settings, profiles and dock layout | keep | Qt shell layout, `active.json`, `profile-state.json`, `profiles\` and `collections\`, lock, and the settings key |
| Sign-in state | keep | TikTok session and VST3 state files |
| Presets and templates | keep | settings/filter preset files |
| Caches | remove | WebView2 profile, Qt local data, VST3 cache |
| Logs and crash reports | remove | classic logs/crash dumps and the engine log (`%LOCALAPPDATA%\Ferrous\logs\ferrous-studio*.log`) |
| Temporary scratch | remove | `%TEMP%\ferrous-qt-*`, autotune temp |

`Cancel uninstall` aborts before anything is removed. Silent uninstall keeps data by default
(`/VERYSILENT`); `/CLEAN=1` removes the enumerated paths.

**Never deleted:** any recording folder, `record.folder`, replay clips, or anything under the
user's Videos folder; the classic app's data; or a `%APPDATA%\Ferrous` /
`%LOCALAPPDATA%\Ferrous` parent that is still non-empty.

## Visual C++ runtime

`windeployqt` was run under `vcvars64.bat`, so the payload contains
`vc_redist.x64.exe` (14.52.37029.0). The installer handles it conservatively:

- The redist is **not** installed into `{app}`. It is staged to `{tmp}` only
  when the wizard task runs, then deleted.
- A **Runtime:** task appears only in the interactive wizard and only when
  `NeedsVcRuntime` reports the x64 2015-2022 runtime missing (checks the
  `HKLM64\SOFTWARE\Microsoft\VisualStudio\14.0\VC\Runtimes\x64` registration,
  then `vcruntime140.dll`, `vcruntime140_1.dll` and `msvcp140.dll`).
- The task is checked by default for interactive installs, but it is a visible
  choice. Silent/unattended installs never run `vc_redist`; preinstall the
  runtime or run `target\qt-package\FerrousStudio-Qt\vc_redist.x64.exe`
  explicitly.
- If the payload has no `vc_redist.x64.exe` (for example after adding
  `--no-compiler-runtime` to `package-qt.ps1`), the installer still compiles
  and simply omits the task. The release then depends on the target machine
  having the runtime.

## Remaining CI and signing work

Not done here, and required before this can be a published preview:

1. **CI job** after the Qt packaging step:
   `ISCC /DAppVersion=<version> installer/FerrousQt.iss`, upload
   `target/qt-package/FerrousStudio-Qt-<version>-Setup.exe` plus its SHA-256.
   Keep this job separate from the egui `Package`/release job.
2. **Signing:** Authenticode-sign `ferrous_qt.exe`, `ferrous_ffi.dll` and the
   installer. Sign the payload before compiling the installer so the embedded
   files are signed. Leave Qt/KDDockWidgets DLLs as shipped (or sign them in a
   separate policy step); never hash-lock or anti-tamper them. Publish SHA-256
   for the installer and zip rather than signing the zip itself.
3. **Clean-machine install test:** verify the Start menu/desktop shortcuts,
   launch from the per-user install directory (or `Program Files` with
   `/ALLUSERS`), Add/Remove entry, and uninstall both with and
   without `/CLEAN=1`. This local run only compiled the installer.
4. **Coexistence test:** install both shells, run both, then uninstall each in
   turn and confirm the other is unaffected (including the `%APPDATA%\Ferrous`
   caveat above).
5. **Payload checks before compiling:** fail the job if `ferrous_qt.exe`,
   `platforms\qwindows.dll`, `Qt6Core.dll`, `Qt6QuickEffects.dll`,
   `ferrous_ffi.dll`, `kddockwidgets-qt62.dll`, the KDDW QML module, the licence
   texts or `THIRD-PARTY-NOTICES.md` are missing.
6. **Qt pin/SBOM/source offer:** pin the Qt version and package hash, publish the
   SBOM and the Qt corresponding-source offer (see `docs/QT-LICENSING.md`).
7. **Sign/notarise policy for the ZIP:** the portable zip remains separate from
   this installer and is not Authenticode-signable; sign the contained binaries
   and publish checksums.
