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
    payload; rerun step 8. Unsigned: SmartScreen warns,
    “Unknown publisher”; publish the SHA-256.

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
    Pass: two lowercase-hex lines (zip, Setup) plus the exe hash.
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

## 8. Owner-only

15. **Publish:** no Qt publish path exists (host, folder, uploader, hashes: owner).
    **Sign:** blocked, no certificate; ships unsigned. **Tag:** a `v*` tag publishes the egui build.
    **Hardware day:** validation blocks 1–8, clean-VM install/uninstall, coexistence. Record in
    BETA-RELEASE §5.2.
