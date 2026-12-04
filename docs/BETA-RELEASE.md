# Shipping the Qt beta

Operational page for putting the Qt shell (`ferrous_qt.exe`) in front of beta users. It is
written for the owner: what goes out, in what order to check it, what to sign, what to say, and
what to do when a build is bad. It does not replace the deep documents it cites.

Companions: [QT-PACKAGING.md](QT-PACKAGING.md) (payload), [QT-INSTALLER.md](QT-INSTALLER.md)
(installer), [VALIDATION.md](VALIDATION.md) (validation day), [QT-CI.md](QT-CI.md) (the CI job),
[USER-GUIDE.md](USER-GUIDE.md) (what users read), [QT-LICENSING.md](QT-LICENSING.md) (licence
obligations). The shipping egui release is a different pipeline: [RELEASING.md](RELEASING.md).

Branch: `ui/modern-shell`. The Qt shell is **not** the `dist` payload; the egui app is still what
a normal user downloads.

## 1. Scope

### 1.1 What the beta includes

Verified against `ui-qt/**` on 2026-12-03. "Working tree" means the feature is wired in the
source tree but **not yet committed**; it only ships if that work lands before the freeze.

| Area | In the beta | State |
|---|---|---|
| Engine lifecycle, event pump, shared-texture preview | real engine (`ferrous_ffi.dll`), async start, 60 fps preview, LUID check | committed |
| Scenes / Sources / Properties | engine-backed lists and CRUD, four source kinds (Color, Test Pattern, Display Capture, Application Audio), X/Y/Scale/Opacity | committed |
| Controls | record, stream (saved or custom credentials), replay buffer, virtual camera; queued start/stop with real completion | committed |
| Mixer | channels, faders, mute, tracks, monitor, delay; read-only device list | committed |
| Mixer solo, master fader, master loudness meter, live device switching | engine ABI wired into the dock | working tree |
| Stats / Performance | engine stats, per-destination table, 30 s graphs, system sampler, GPU pass timings | committed |
| Filters | schema-generated chain editor, Apply/Revert, shared presets | committed |
| VST3 | scan, parameters, programs, state, embedded plugin editor (hosting only, not an insert) | committed |
| Browser | WebView2 dock with airspace guard (needs the Evergreen runtime) | committed |
| Soundboard | pads, editor, persistence; **plays no audio** | committed |
| TikTok LIVE + chat | managed room hand-off, no key ever shown or stored; read-only chat feed | committed |
| Setup & Benchmark, Pre-flight, Import from OBS, Save diagnostics | all four dialogs over their ABIs | committed |
| Diagnostics log tail | engine log path passed to the bundle | working tree |
| Settings | 8 tabs generated from `ferrous.config.schema/1`, search, validation, presets, masked secrets | committed |
| Docks and themes | 15 docks, save/restore/reset layout, three themes | committed |

The known gaps inside those working areas (no settings or scene persistence, four source kinds
only, output-only preview, KDDW tab-order and side-bar limits) are user-visible and belong in
the release note; see §6.

### 1.2 What is explicitly not in the beta

Each row was checked against the tree. None of these may be claimed in the release note.

| Deferred item | What the tree actually has | Why it is post-beta |
|---|---|---|
| Multiview / projector **output** (P1-6) | `MultiviewPanel.qml` + `multiviewbridge` edit and preview the `ferrous.multiview/1` geometry only; `Main.qml` states the renderer does not exist | No auxiliary renderer or projector window |
| GPU device-loss recovery (M2) | `enginebridge.cpp` reports `FERROUS_EV_DEVICE_LOST` as `GPU device lost`; nothing rebuilds | A GPU reset means restart the app |
| HDR / 10-bit (P2-3) | Preview is BGRA8; `enginepreviewsource.cpp` notes `RGBA16F` is reserved for a future HDR canvas and refused | Product decision still open in `REBUILD-PROGRESS.md` |
| Templates | No panel; `ferrous-templates-ffi` is not in the staged DLL list (`QT-CI.md`) | Library only |
| Scene doctor | No panel; `ferrous-scenecheck-ffi` not staged | Library only |
| Watchdog incidents | No panel; `ferrous-watchdog-ffi` not staged; nothing acts on incidents | Library only |
| Loudness gain advice / targets | The meter is in the mixer (working tree); the loudness crate's advice and the `-14/-16/-23 LUFS` targets have no panel | Library only |
| Automation | No panel; `ferrous-automation-ffi` not staged | Library only |
| Chat rules / commands / gifts | Chat dock is a read-only feed; `ferrous-chatrules-ffi` not staged | Library only |
| Stream services (key validation, bitrate ladder, platform catalog) | `Settings → Stream → Service` fills a server; no validation call; crate not staged | Library only |
| Vertical canvas | `Settings → Video → Vertical canvas` sets a size; no editor and no per-scene placement; the vertical replay clip needs it | ABI only |
| Scene and engine-settings persistence, migration from egui | Nothing is read or written; the only shared files are the two preset stores. `ferrous-migrate-ffi` has no panel and is not staged | Deliberate beta cut |
| Global hotkeys | Settings has a hotkey list editor; `ui-qt` never calls `RegisterHotKey` | Not wired |
| Remote control (obs-websocket) | Settings fields exist; no server is started; `ferrous-remote-ffi` not staged | Not wired |
| Signed update check | No update call; `ferrous-update-ffi` not staged | Not wired |
| Studio Mode, transitions, projector, browser JS bridge | Absent | Roadmap |

**Rule for the owner:** if a bullet in §6 or the release note is not in the left table of §1.1,
it is a bug in the note, not a feature.

## 2. Pre-flight checklist

Run in this order from the repository root, on the machine that will produce the artifacts.
Every command below exists in the tree. Do not run a publish step until §5's go/no-go passes.

Before step 1, freeze: `git status --porcelain` must be empty, and the build must come from a
named commit. A release candidate built from a dirty tree cannot be reproduced or rolled back.

| # | Step | Command | Pass criterion | Artifact |
|---|---|---|---|---|
| 1 | Workspace tests | `cargo test --workspace` | exit 0, no failures; the hardware-only `#[ignore]` tests do not count as run | terminal log |
| 2 | Lints | `cargo clippy --workspace --all-targets -- -D warnings` | exit 0, zero warnings | terminal log |
| 3 | Formatting | `cargo fmt --all -- --check` | exit 0 | terminal log |
| 4 | Staged FFI DLLs | see the ten-crate build below | all ten DLLs newer than the sources in `target\release` | `target\release\*.dll` |
| 5 | Payload + zip | `pwsh -File tools/package-qt.ps1` | staging summary printed, built-in 6 s launch passes, zip written | `target\qt-package\` |
| 6 | Installer | `ISCC /DAppVersion=<version> installer/FerrousQt.iss` | `Successful compile`; payload assertion did not throw | `target\qt-package\FerrousStudio-Qt-<version>-Setup.exe` |
| 7 | Hardware report | `pwsh -File tools/hardware-report.ps1` | verdict read and `ATTENTION:` list resolved (see note) | `%TEMP%\hardware-report-<host>-<date>.md`/`.json` |
| 8 | A/V soak | `pwsh -File tools/soak-av.ps1 -Minutes 30` | **blocked for Qt** (no global hotkey); run for engine evidence, then the manual substitute below | `<output>.mkv.report.txt` |
| 9 | Validation day | blocks 1–8 of `VALIDATION.md` | no block failed; a skip is recorded, not counted | diagnostics zip, screenshots, CSVs |
| 10 | Qt CI | Actions → **Qt shell packaging** → Run workflow | `qt-deploy-check` passed and the job is green (GPU-less allowances below) | `ferrous-qt-package-win64` (7 days) |
| 11 | Hashes | `Get-ChildItem target\qt-package -File` + `Get-FileHash` (see §3) | `SHA256SUMS` lists zip and Setup with lowercase hex | `target\qt-package\SHA256SUMS` |

### Step 4: the ten staged DLLs

`package-qt.ps1` asserts every one of these in `target\release` and later asserts that the staged
process loaded it from the staged folder. Build the exact set, `--locked`, in one invocation (this
is the CI command):

```powershell
cargo build --release --locked `
  -p ferrous-ffi -p ferrous-tiktok-ffi -p ferrous-vst3-ffi `
  -p ferrous-autotune-ffi -p ferrous-config-ffi -p ferrous-obsimport-ffi `
  -p ferrous-preflight-ffi -p ferrous-diagnostics-ffi `
  -p ferrous-filters-ffi -p ferrous-multiview-ffi
```

`cargo build --release -p ferrous-ffi` alone is **not** enough: the shell loads nine optional
bridges beside it, and packaging fails by name if one is missing.

### Step 5: packaging notes

- `-SkipBuild` reuses an existing `ui-qt\build`; use it only if that build is from the frozen
  commit.
- The script refuses an output directory inside `dist/`, `dist-redist/` or `release/`. Leave the
  default `-OutputDir target\qt-package`.
- Read `target\qt-package\verify\launch-summary.txt`: it must show `kddockwidgets-qt62.dll` and
  `ferrous_ffi.dll` loaded from the **staged** folder. On this development machine the compile-time
  fallback `D:/build/kddw` can also satisfy the QML module; a clean machine has no fallback.
- The payload contains **no `ffmpeg.exe`**. Unless the owner decides to bundle it (§8), record and
  stream fail until FFmpeg is installed. Say so before the RC, not after.

### Step 7: reading the hardware report

The script is read-only and **exits 0 even when a check fails**. The verdict is the
`## 8. Verdict` table (`ok` / `ATTENTION` per row) plus the `ATTENTION:` list.

- Required: `FFmpeg found`, `Log present`, `Packaged executable`, and `NVENC available` if the
  beta claims hardware encoding.
- Informational and allowed to fail: `HDR present`, `Mixed DPI`, `Refresh >= 144 Hz`. A no to any
  of them removes a validation block; record which block is now unmeasurable.
- The report is also the record of the exe/DLL hashes and the `FERROUS_*` flags for the day.

### Step 8: the soak is blocked for the Qt shell

`tools/soak-av.ps1` starts and stops recording through **the app's own global hotkey**. The Qt
shell never registers one (§1.2), and the script writes an egui-style profile
(`%APPDATA%\Ferrous Studio\settings.json`) that the Qt shell does not read. Pointed at
`ferrous_qt.exe`, the soak launches the app, presses the hotkey, and records nothing; it fails as
"recording never appeared".

Do this instead:

1. Run the soak against the egui release build as the **engine** evidence:
   `pwsh -File tools/soak-av.ps1 -Minutes 30` (or add
   `-Exe "dist\Ferrous Studio.exe"` if `target\release\ferrous.exe` is not built). Keep its report.
2. On the Qt shell, do the manual equivalent inside validation block 8: start record and stream
   from the **Controls** cards, run 30 minutes with the preview open, stop, and wait for both
   chips to reach `IDLE`. Check the file with `dist\ffprobe.exe`: duration matches the wall-clock
   window within 2 s, video and audio stream lengths differ by less than 0.5 s, and the frame
   count is `duration × fps` within 0.1 %.
3. Record it as "manual soak" in the evidence. Do not report the automated soak as passed.

> `VALIDATION.md` block 8 currently shows `tools/soak-av.ps1 -Seconds 1800`; the script has no
> `-Seconds` parameter and the flag would fail. Use `-Minutes 30`.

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
| 8. Soak (30 min) | as the manual substitute above | report, numbers, recording |

A skip is not a pass; the release note must name the block that could not be run and why.

### Step 10: the CI run

`gh workflow run "Qt shell packaging"` (or the Actions tab). The job builds the same ten DLLs,
runs their suites on `--profile ci-test`, builds `ui-qt`, stages, runs `--verify` and
`--verify-restore`, and uploads `ferrous-qt-package-win64` for 7 days.

- Fails on a missing payload file or a GPL-only Qt module: that is a real failure.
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
| Launch evidence | packaging smoke test | `target\qt-package\verify\launch-summary.txt`, `launch-stderr.log` |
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
- sign anything, or publish a build whose installer was signed with an unapproved certificate;
- edit or replace the previous build's artifacts in place;
- touch `release/` or `dist/` from the Qt packaging step.

## 4. Signing and SmartScreen

**Status: blocked.** Nothing in the tree signs: `package-qt.ps1` says it does not sign,
`installer/FerrousQt.iss` installs only, `qt.yml` has `contents: read` and no signing step, and no
certificate, timestamp URL or thumbprint is configured. Every box below is blocked until a code
signing certificate and an approved signing step exist.

### 4.1 Checklist (blocked items marked)

- [ ] **BLOCKED — no certificate.** Record the certificate subject as `<CERT_SUBJECT>` (for example
      `CN=KelboLive, O=..., C=...`), its SHA-1 thumbprint `<THUMBPRINT>`, the timestamp server
      `<TIMESTAMP_URL>`, and the expiry date. Prefer a hardware token or a managed signing service;
      keep the key off the build machine's disk.
- [ ] **BLOCKED — no sign hook in `package-qt.ps1`.** The script zips before anything could be
      signed, so the zip it writes holds unsigned binaries. Add a post-stage signing step to the
      script (preferred), or sign the staged folder and recreate the zip with `Compress-Archive`.
- [ ] Sign the payload **before** compiling the installer, so the copies inside Setup are signed:
      the exe and all ten `ferrous*_ffi.dll` files. Leave Qt, KDDockWidgets and
      `WebView2Loader.dll` alone.
      ```powershell
      signtool sign /sha1 <THUMBPRINT> /fd SHA256 /tr <TIMESTAMP_URL> /td SHA256 `
        target\qt-package\FerrousStudio-Qt\ferrous_qt.exe `
        target\qt-package\FerrousStudio-Qt\ferrous*.dll
      ```
- [ ] Recreate the portable zip after signing, then confirm the exe inside it verifies.
- [ ] Compile the installer, then sign it:
      ```powershell
      signtool sign /sha1 <THUMBPRINT> /fd SHA256 /tr <TIMESTAMP_URL> /td SHA256 `
        target\qt-package\FerrousStudio-Qt-<version>-Setup.exe
      ```
- [ ] Do **not** sign the zip; publish its SHA-256 and the hash of the signed exe instead.
- [ ] Leave Qt and KDDockWidgets DLLs as shipped. Never hash-lock, anti-tamper or block replacing
      them — that breaks the LGPLv3 obligation (`QT-LICENSING.md` §5).
- [ ] Verify every signed file:
      ```powershell
      signtool verify /pa /v target\qt-package\FerrousStudio-Qt\ferrous_qt.exe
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

- only these may change: a blocker fix (with its own commit and a re-run of §2 steps 1–6),
  documentation that is wrong about the build, the version string, and the hashes;
- no dependency bumps, no Qt/KDDW/WebView2 version changes, no refactors, no new panels, no
  performance work, no doc restructuring;
- every artifact is rebuilt from the frozen commit and re-hashed; a previously built zip is never
  "the same" after a rebuild;
- the validation-day evidence names the commit and the exe SHA-256 it was run against.

If the freeze cannot hold, cut a new RC and re-run the checklist. Do not patch the binaries.

### 5.2 Go / no-go

All must be yes. The owner signs this list before anything is uploaded.

- [ ] Tree clean at the frozen commit; every artifact built from it.
- [ ] Steps 1–6 green; the installer compiled from the final payload.
- [ ] Hardware report read; every `ATTENTION` either fixed or written down as a known limit.
- [ ] Validation day: blocks 1–7 no failures, block 8 done manually (or its skip recorded).
- [ ] Qt CI green with `qt-deploy-check` passed.
- [ ] Install / launch / uninstall on a clean VM: shortcuts, Add/Remove entry, running guard,
      defaults keep user data, `/CLEAN=1` removes only the listed paths, recordings untouched.
- [ ] Coexistence: install both shells, run both, uninstall each; the other still works.
- [ ] `SHA256SUMS` matches the uploaded files; the note quotes the same hashes.
- [ ] Licence payload present: `licenses/` (Qt LGPL/GPL, KDDW), `THIRD-PARTY-NOTICES.md`,
      `LICENSE`; no GPL-only Qt module staged; corresponding source / source offer decided.
- [ ] §6 blurb reviewed and the known limits match §1.2.
- [ ] Signing decision recorded: shipped signed, or shipped unsigned with the warning text (§4.2).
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
  settings/state, the env allow-list and a manifest; the log tail appears only after the log-path
  change is committed. It never uploads; ask the user to attach it.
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
> - Scenes and engine settings are not saved between runs. Settings last until you exit; save a
>   Settings preset if you need to reproduce them. The dock layout, TikTok settings, VST3 state and
>   presets do persist.
> - Nothing is migrated from the old app.
> - Add Source offers Color, Test Pattern, Display Capture and Application Audio only. There is no
>   Window, Game, Camera, Media, Text or Browser source.
> - The preview is output only: move and scale a source from Properties, not by dragging.
> - VST3 plugins are hosted and editable, but no audio is routed through them.
> - Multiview and projectors are configuration and preview only; there is no multiview output.
> - No templates, scene doctor, loudness advice, watchdog incidents, stream-key validation,
>   automation, chat rules or update check. The libraries exist; the panels do not.
> - HDR and 10-bit are out of scope. Everything is SDR 8-bit.
> - A GPU reset or driver update is not recovered automatically; restart the app.
> - FFmpeg is not bundled: install it and add it to PATH (or set Settings → Advanced → FFmpeg
>   path) before recording or streaming.
> - The dock library cannot reorder tabs or use side bars, and a floating dock has its own scene
>   graph.
> - The shell does not register global hotkeys, does not start the remote-control server, and the
>   Soundboard plays no audio.
> - Diagnostics bundles carry no log tail in this build (once the log-path change lands, they will).
> - Windows may warn on first run because the build is new; check the published SHA-256 before
>   running it.
>
> Report a problem with **View → Save diagnostics…** and attach the zip. Never post a stream key.

When the working-tree items in §1.1 land, delete the matching bullet (mixer solo/master/loudness
and the diagnostics log tail) rather than leaving the note out of date.

## 7. Post-release: the first 48 hours

| Check | When | Where | What is normal | What is not |
|---|---|---|---|---|
| Crash and error review | +4 h, +24 h, +48 h | `%LOCALAPPDATA%\Ferrous\logs\ferrous-studio.log` + rotations; `native-crash.txt`, `crash-*.txt` | isolated errors tied to a plugin or a driver | any crash on launch, a repeat crash with the same last log line, a crash after a clean start with the default layout |
| Real-stream health (watchdog substitute) | after each report | user's Stats/Performance numbers and the log's `perf:`/`pipe/frame` lines | fps near target, zero encoder drops, no reconnect beyond a network blip | fps below 90 % of target for 3 s, more than 5 encoder drops/min, repeated GPU stalls, render overrun, unexplained `skipped_frames` |
| A/V and recording integrity | first reports | recordings + `ffprobe` numbers | duration matches the session, A/V delta < 0.5 s, missing frames < 0.1 % | a file that does not finalise after `IDLE`, missing audio, drift beyond the threshold |
| Install / uninstall | first 20 reports | user reports, installer log | SmartScreen "More info → Run anyway"; a WebView2 notice; a VC++ task on a clean Win10 | setup refuses with files missing, uninstall deletes anything outside the published list, recordings or classic-app data lost, uninstall leaves the app registered |
| Licence / payload | +48 h | packaged folder on a user machine | `licenses/`, notices and `LICENSE` present | missing licence text, a GPL-only Qt module, a Qt DLL replaced by policy rather than by the user |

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

## 8. Decisions the owner must make before an RC

1. **Version scheme.** The workspace version is currently 1.1.6 and is shared with the egui
   release; it also names the zip. Tagging it publishes the egui build, not this one. Does the beta
   carry its own version, and does `release.py prepare` run for it (it edits the egui release notes
   too)?
2. **Publish path.** There is none for Qt (§3.3). Decide the host, the folder, who uploads, and
   whether a Qt release workflow is written before the beta or the upload stays manual.
3. **Certificate.** Signing is fully blocked (§4). Buy/borrow a certificate and a timestamp URL, or
   ship unsigned with the §4.2 wording. This decides what the download page says.
4. **FFmpeg.** The payload has none, so record/stream fail out of the box. Bundle a build (as the
   egui installer does), link to one, or make "install FFmpeg" a first-run blocker. Pre-flight
   already reports it; that is not the same as shipping it.
5. **Scope of the freeze.** The mixer solo/master/device-switch/loudness work and the diagnostics
   log tail are wired but uncommitted. Ship them (commit, retest, update `USER-GUIDE.md`, which
   still says they are absent) or hold them for the next beta. Do not ship a half-committed tree.
6. **GPU budget.** `GPU-BUDGET.md` is binding and still lists "needs proof" items; if the release
   note makes any performance claim, it needs a measured before/after from `render_bench`,
   `pipeline-budget.ps1` or `gpu-probe.ps1`.
7. **Licence source offer.** Decide the corresponding-source location for this exact tag and Qt
   pin before publishing (`QT-LICENSING.md` §5), not after a request arrives.
