# Qt beta release runbook

Companion to [BETA-RELEASE.md](BETA-RELEASE.md) §3/§5, run from the repo root.
`<version>` is `Cargo.toml`'s version (`1.1.6`) and must match `/DAppVersion` and the zip name. Set
`$env:QT_ASSUME_STDERR_HAS_CONSOLE = "1"` once per terminal or the GUI exe logs nowhere.

## 1. Before anything

1. **Freeze the tree.** `git status --porcelain` → no output; `git rev-parse --short HEAD` → record
   it. Fail: commit; never package a dirty tree.
2. **Engine DLLs newer than their sources.**
   ```powershell
   $src=(Get-ChildItem crates -Recurse -Filter *.rs | Sort-Object LastWriteTime -Desc | Select-Object -First 1).LastWriteTime; Get-ChildItem -Path target\release\ferrous*.dll,target\release\ferrous-obs-host.exe | Where-Object LastWriteTime -lt $src
   ```
   Pass: no output. Fail: a stale name → run step 5.
3. **Full evidence suite, on the binary that ships.**
   ```powershell
   ui-qt\build\ferrous_qt.exe --verify --verify-dir ui-qt\build\verify 2>&1 | Tee-Object ui-qt\build\verify\gate-verify.log
   ```
   Pass: `[verify] summary: kind=end | … | failures=0 | … | RESULT=PASS`, exit 0, and the
   PNG count (279 on 2026-12-05) not below the last green run; ~6.6 min warm. Fail:
   `[verify] assert FAILED:` names the case. Then
   `ui-qt\build\ferrous_qt.exe --verify-restore --verify-dir ui-qt\build\verify` must print
   `[verify-restore] status: restored layout v…` and `open:`, exit 0.
4. **Window sizes.**
   ```powershell
   ui-qt\build\ferrous_qt.exe --verify-sizes --verify-dir ui-qt\build\verify\sizes --layout-file ui-qt\build\verify\sizes\layout.json 2>&1 | Tee-Object ui-qt\build\verify\gate-sizes.log
   ```
   Pass: four `[verify-sizes] WxH panels: N bad: 0`, then
   `[verify-sizes] done | failures: 0 | pngs: 4`; 3–4 `size-*.png` (a clamped request overwrites).
   **Exits 0 either way — gate on the log.** No line in ~30 s: the engine never
   started; kill it. Not in `main.cpp`'s verify list: it uses your real profile/log;
   `--layout-file` protects the layout.

## 2. Build

5. **Release engine and bridges.**
   ```powershell
   cargo build --release --locked -p ferrous-ffi -p ferrous-tiktok-ffi -p ferrous-vst3-ffi -p ferrous-autotune-ffi -p ferrous-config-ffi -p ferrous-obsimport-ffi -p ferrous-preflight-ffi -p ferrous-diagnostics-ffi -p ferrous-filters-ffi -p ferrous-multiview-ffi -p ferrous-migrate-ffi -p ferrous-vertical-ffi -p ferrous-hotkeys-ffi -p ferrous-remote-ffi -p ferrous-remote-dispatch-ffi
   ```
   Pass: a `Finished` release line and 15 `ferrous*_ffi.dll` in `target\release`. Fail: step 7
   names the missing crate; `-p ferrous-ffi` alone is not enough.
6. **Qt release build** (from `vcvars64.bat`, VS 18 / Qt 6.8.3):
   ```powershell
   cmake -S ui-qt -B ui-qt\build -G Ninja -DCMAKE_BUILD_TYPE=Release "-DCMAKE_PREFIX_PATH=D:\Qt\6.8.3\msvc2022_64;D:\build\kddw-install" -DKDDW_QML_IMPORT_DIR=D:/build/kddw
   cmake --build ui-qt\build
   ```
   Pass: `a11y lint: fractional font.pixelSize literals in ui-qt/*.qml: 0 (expected 0)` and
   `ui-qt\build\ferrous_qt.exe`; read the lint number, not the exit code. Fail: a
   warning names a file with a fractional `font.pixelSize` (Qt 6.8.3 drops it silently).

## 3. Payload

7. **Payload-list parity.**
   ```powershell
   pwsh -NoProfile -File tools/check-payload-parity.ps1
   ```
   Pass (exit 0): `manifest : 52 files, 15 FFI DLLs, 13 licences` /
   `derived  : installer guard current, cmake 15/15, ci crates 15/15 (build+test)` /
   `payload list parity passed.` Fail: the drift line names the file.
8. **Stage, audit, launch-check, zip.**
   ```powershell
   pwsh -File tools/package-qt.ps1 -SkipBuild
   ```
   `-SkipBuild` requires step 6's build from this commit. Pass in-tool:
   `files : ~1439 (~377 MB)`, `DLLs : 105`,
   `install : ferrous_vcam.dll -> regsvr32 (installer, machine-wide)`,
   `licences: 13 declared`, `payload check passed: …`, then `Qt shell package ready` with the
   folder and `…-<version>-win64.zip` (~163 MB). Read
   `target\qt-package\verify\launch-summary.txt`: `result=alive after 6 s…`, every FFI DLL loaded
   from the **staged** folder, `kddw_qmldir=staging` (dev may say `compile-time fallback`; a clean
   machine must not). Fail: the audit names the missing file or undeclared DLL; no
   `.pdb/.lib/.exp/.ilk` may exist.

   One prerequisite is implicit: the manifest ships the workspace VST3 test bundle
   (`vst3-plugins\FerrousTestGain.vst3\...`), which `ui-qt/CMakeLists.txt` copies into the build
   tree only when `target\debug\vst3_test_gain.dll` (or the release copy) exists. Step 1's workspace
   sweep builds it; if step 8 fails with
   `vst3-plugins/FerrousTestGain.vst3/... <- …` in the unresolved list, run
   `cargo build -p vst3-test-gain` and re-run step 6 before packaging. Do not delete the manifest
   entry to get past it.
9. **FFmpeg pin.**
   ```powershell
   & target\qt-package\FerrousStudio-Qt\ffmpeg.exe -version | Select-Object -First 1; Get-FileHash target\qt-package\FerrousStudio-Qt\ffmpeg.exe -Algorithm SHA256; Test-Path target\qt-package\FerrousStudio-Qt\licenses\ffmpeg-LICENSE.txt
   ```
   Pass: `ffmpeg version N-129398-gbfce5ca571 …`, hash
   `2B2E9BE5267F086CBF3922D2ABA9E53C116515D915B4F9F0AF395FEADEDF67DE`, `True`. Fail: another hash
   means a `PATH`/`dist` build was staged; rerun step 8 with `-FfmpegPath`.

## 4. Installer

10. **Compile Setup.**
    ```powershell
    ISCC /DAppVersion=1.1.6 installer/FerrousQt.iss
    ```
    Pass: `Successful compile (… sec)` and
    `target\qt-package\FerrousStudio-Qt-1.1.6-Setup.exe` (~115 MB). Exit 2 naming a file = stale
    payload; rerun step 8. Needs Inno Setup **6.6 or newer** (the uninstall data dialog and the
    `IsAdmin` elevation checks use the 6.6 API). Unsigned: SmartScreen warns, “Unknown publisher”;
    publish the SHA-256 (10a and step 12). No signing step exists and none is added
    (`BETA-RELEASE.md` §4); do not add a certificate for this release.

### 10a. Installer first run: clean-machine tester steps

Run on a clean Windows 11 VM (or Windows Sandbox), then repeat the install/uninstall half on a
clean Windows 10 image. This is the short form of `QT-PACKAGING.md`'s acceptance script; that file
stays authoritative for every uninstall path. Record pass/fail per line, with the Setup's hash.

1. **Hash before running anything.**
   ```powershell
   Get-FileHash .\FerrousStudio-Qt-<version>-Setup.exe -Algorithm SHA256
   Get-FileHash .\FerrousStudio-Qt-<version>-win64.zip -Algorithm SHA256
   ```
   Compare case-insensitively with `SHA256SUMS` and the published values (step 12/13). Mismatch:
   stop, do not run it.
2. **SmartScreen.** The Setup is self-signed, not CA-signed (`docs/SIGNING.md`, `BETA-RELEASE.md` §4,
   `KNOWN-ISSUES.md` KI-25), so a clean machine shows “Windows protected your PC” / “Unknown
   publisher”. Choose **More info → Run anyway** only after the hash matches. Testers may trust the
   published `.cer` first to see the publisher name; that does **not** remove SmartScreen. Never
   disable SmartScreen or add a folder exclusion. Files Setup writes into `{app}` do not carry the
   download mark, so the installed exe normally starts without a warning; an exe extracted from the
   zip does keep it and may warn once.
3. **Install with the defaults** (per user, no elevation). Expect exactly one UAC prompt from
   `regsvr32.exe` if **Register the virtual camera** is left ticked **and this is Windows 11**; on
   Windows 10 the task is not offered (the camera API does not exist there). Declining that prompt,
   or a silent per-user install, still completes with the camera inactive (KI-29). When upgrading an
   earlier preview, close any app that is using the camera first: the Windows Frame Server can keep
   `ferrous_vcam.dll` open and Setup cannot replace a file in use.
4. **The installed folder is complete.**
   ```powershell
   $app = "$env:LOCALAPPDATA\Programs\Ferrous Studio Qt Preview"
   (Get-ChildItem $app -Filter 'ferrous*_ffi.dll').Count   # 15
   Test-Path "$app\ferrous_vcam.dll", "$app\ferrous-obs-host.exe", "$app\ffmpeg.exe",
             "$app\WebView2Loader.dll", "$app\kddockwidgets-qt62.dll",
             "$app\platforms\qwindows.dll", "$app\com\kdab\dockwidgets\qmldir",
             "$app\licenses\ffmpeg-LICENSE.txt", "$app\THIRD-PARTY-NOTICES.md"
   ```
   All True. `ffmpeg.exe -version` names `N-129398-gbfce5ca571` and its SHA-256 matches step 9.
5. **Start menu and Add/Remove.** `%APPDATA%\Microsoft\Windows\Start Menu\Programs\Ferrous Studio
   Qt Preview` holds the app, **Third-Party Notices** (opens in Notepad) and the uninstaller; a
   desktop icon exists only if the task was left ticked. Add/Remove Programs lists
   `Ferrous Studio Qt Preview … (Preview Build)`.
6. **Launch from the shortcut** (not from `target\qt-package`). First run offers the classic-profile
   import; **Skip** must be remembered. `View → Pre-flight checks` shows the bundled `ffmpeg.exe`
   path and version; `View → Save diagnostics…` writes one zip. A missing or quarantined
   `ffmpeg.exe` leaves Record/Stream refused with that message (KI-15): check the file's hash before
   calling it a packaging bug. Move a dock, close the shell, then check
   `%APPDATA%\Ferrous\Ferrous Studio Qt Shell` holds `dock-layout.json`, `profile-state.json`,
   `active.json`, `profiles\`, `collections\`, and that `%LOCALAPPDATA%\Ferrous\logs\ferrous-studio.log`
   exists.
7. **Virtual camera (Windows 11 only).** Approve the install prompt, start **VIRTUAL CAMERA** in
   Controls, then open the Windows Camera app and pick `Ferrous Studio Virtual Camera`. Registration:
   ```powershell
   Get-ItemProperty 'HKLM:\Software\Classes\CLSID\{93AC3189-7309-4939-A983-6883CEE48652}\InprocServer32'
   ```
   `(default)` is `<install folder>\ferrous_vcam.dll`, `ThreadingModel` is `Both`. Absent or pointing
   elsewhere: the install log says why (approval declined / not elevated / not Windows 11).
8. **Running guard.** With the shell open, run the Setup again and then `unins000.exe`: both must
   refuse with “Ferrous Studio is running…”. Close the shell and confirm the uninstaller proceeds.
   This exercises the `tasklist` guard; it previously had a quoting bug that made it never match.
9. **Uninstall, keep everything** (untick all six boxes): layout, `profiles\`, `collections\`,
   presets and the classic app's `%APPDATA%\Ferrous Studio\settings.json` survive; a sentinel file in
   `D:\ferrous-uninstall-test\recordings` survives. Then reinstall and run
   `unins000.exe /VERYSILENT /CLEAN=1`: those user paths go, `%LOCALAPPDATA%\Ferrous\logs` goes,
   recordings still survive. The full path table and steps 4–9 of the acceptance script are in
   `QT-PACKAGING.md`.
10. **On failure**, rerun Setup with `/LOG="%TEMP%\ferrous-qt-install.log"` and attach the log; it
    records the regsvr32 result and every skipped registration reason.

## 5. Soak

11. **Thirty-minute A/V soak** (`Ctrl+Alt+Shift+F12` must be free; records, does not stream):
    ```powershell
    pwsh -File tools/soak-av.ps1 -Shell qt -Exe target\qt-package\FerrousStudio-Qt\ferrous_qt.exe -Minutes 30 -Output target\qt-package\soak\ferrous-qt-beta.mkv -Keep
    ```
    Leave **Stats/Performance** open: encoder drops 0; encoder groups/NVENC sessions constant
    (rising = restart); encoder/spare VRAM flat; preview ~60 fps, no stall >100 ms. Pass:
    `RESULT: PASS`, exit 0, and in
    `target\qt-package\soak\ferrous-qt-beta.mkv.report.txt` duration within 2 s, |video−audio| < 0.5 s,
    missing frames < 0.1 %. Exit 2 short, 3 drift, 4 missing, 5 no start/no audio. The stream half is
    manual: 30 min, stop both, two `IDLE` chips.

## 6. Artifacts

12. **Hashes.**
    ```powershell
    Get-ChildItem target\qt-package -File | Where-Object { $_.Extension -in '.zip','.exe' } | ForEach-Object { "{0}  {1}" -f (Get-FileHash $_.FullName -Algorithm SHA256).Hash.ToLower(), $_.Name } | Set-Content target\qt-package\SHA256SUMS; Get-FileHash target\qt-package\FerrousStudio-Qt\ferrous_qt.exe -Algorithm SHA256
    ```
    Pass: two lowercase-hex lines (zip, Setup) plus the exe hash. `SHA256SUMS` is what testers
    compare (10a step 1); publish it next to the download with the exact file names. Run this
    **after** signing (`package-qt.ps1 -Sign`, then `ferrous-sign.ps1 Sign -SetupOnly`): the hash of an
    unsigned build does not match the signed file. `ffmpeg.exe` stays unsigned (third-party GPLv3) and
    its own hash is published. Signing is tamper evidence only; the hash is still the clean-machine
    check (`docs/SIGNING.md`).
13. **Hand over:** zip, Setup, `SHA256SUMS`, exe and `ffmpeg.exe` hashes,
    `target\qt-package\verify\` (`launch-summary.txt`, `launch-stderr.log`), `ui-qt\build\verify\`
    (`gate-*.log`, `size-*.png`), soak report + recording.
    **Never include** stream keys, tokens, `tiktok.session`, the `%APPDATA%` profile,
    `webview2-profile` or private recordings.

## 7. Rollback

14. Keep the previous zip, Setup and `SHA256SUMS` byte-for-byte before uploading. To withdraw: unpin
    the link and mark the note withdrawn with the reason and exe hash; restore the previous files and
    hashes; installed users uninstall **Ferrous Studio Qt Preview** (keep data) and run the previous
    Setup; portable users replace the folder, never merge. Refused layout: rename
    `%APPDATA%\Ferrous\Ferrous Studio Qt Shell\dock-layout.json`, press **Reset**. **Never re-tag or
    reuse the same version** for rebuilt bytes — bump and rerun.
15. **Virtual camera after an uninstall.** The camera has one machine-wide CLSID, so the preview's
    registration replaces a classic-app one while it is installed, and uninstalling the preview
    removes it rather than restoring the classic path. After removing the preview on a machine that
    also runs the classic app, open the classic app's **Tools → Install Virtual Camera** once (or run
    `regsvr32 /s "<classic install>\ferrous_vcam.dll"` elevated). Windows 11 only; see KI-29.

## 8. Owner-only

16. **Publish:** no Qt publish path exists (host, folder, uploader, hashes: owner).
    **Sign:** decided and implemented - self-signed for now (`PRODUCT-DECISIONS.md` #1,
    `docs/SIGNING.md`); no CI signing, and it does not remove SmartScreen. **Tag:** a `v*` tag
    publishes the egui build. **Hardware day:** validation blocks 1–8, clean-VM install/uninstall,
    coexistence. Record in BETA-RELEASE §5.2.
