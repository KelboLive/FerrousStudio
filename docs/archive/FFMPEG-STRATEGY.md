# FFmpeg in the Qt payload — a decision for the owner

Status: **decided — option A, bundle `ffmpeg.exe` — accepted by the owner on 2026-12-04.** Packaging
now stages the binary (`tools/package-qt.ps1` resolves `-FfmpegPath`, `FFMPEG_BIN`, `dist\ffmpeg.exe`
or PATH, copies it beside the shell, stages the licence, asserts it and runs `ffmpeg.exe -version`
before the package is built); the installer refuses to compile without it and the parity script
checks all three lists. **Still open:** the launch-time pre-flight and the Start gate in §6, which
need `ui-qt`. Every number was measured on this machine on 2026-12-04 (tree at `acb5927`), except
where marked **not measured**.

## 1. Why it bites

The engine never links FFmpeg: no crate in the workspace depends on an FFmpeg library, and
`ferrous-output` spawns `ffmpeg.exe` and pipes raw frames into stdin
(`crates/ferrous-output/src/lib.rs:649-657`). The binary is found by
`ferrous_encode::ffmpeg::locate` in this order (`crates/ferrous-encode/src/ffmpeg.rs:13-32`):
Settings → `ffmpeg.exe` beside the exe → `ffmpeg\bin\ffmpeg.exe` beside the exe → `PATH`.

The Qt payload (`target\qt-package\FerrousStudio-Qt`) holds 69 top-level entries, 1,427 files,
204.9 MiB, and **no `ffmpeg.exe`** (`tools/package-qt.ps1:1059-1113` stages only Qt, KDDW, the FFI
DLLs and notices). On a clean machine every step of the search fails.

| Action | What actually happens | What the user sees today |
|---|---|---|
| Record | Start returns "queued"; the worker's spawn fails (`outputs.rs:475-482, 964-990`) | card `STARTING` → `FAILED`, detail line `couldn't launch FFmpeg (ffmpeg.exe): The system cannot find the file specified. (os error 2)` (`ui-qt/ControlsPanel.qml:30-159, 415-423`) |
| Stream | same path | same text |
| Replay buffer | `start_replay` builds an FFmpeg segment output (`ferrous-engine/src/lib.rs:2449-2471`) | `FAILED`; **Save** stays disabled because it needs `running` (`ControlsPanel.qml:395-402`) |
| Setup & Benchmark | the sweep encodes through FFmpeg | the dialog needs FFmpeg before it can run (`docs/USER-GUIDE.md:548`) |
| Virtual camera | DirectShow driver, no FFmpeg (`ferrous-engine/src/lib.rs:2369`) | **works** — the camera appears, but nothing can record into it |
| Pre-flight | `check_ffmpeg`, `check_encoders` | FFmpeg row `FAIL`, encoders row `WARN` |

Nothing warns at launch. The first sign is the failed chip, after the user has pressed Start.

This machine hides the problem: WinGet's `ffmpeg 9.0.2-full_build` (gyan.dev) is on `PATH`, so the
packaged app finds it at the last step and records. A clean machine has no last step.

**Why the script stages none of it.** `package-qt.ps1` stages exactly what `windeployqt` does not
know about (`docs/QT-PACKAGING.md:54-73`); FFmpeg was left as an owner decision
(`docs/archive/BETA-RELEASE.md:118-119, 457-459`), and the tree records no further rationale. The three costs
that decision trades are measurable: **size** (+165.0 MiB staged, zip 98.5 to 161.5 MB, installer
61.2 to 114.2 MB, both actual from the first packaged build on 2026-12-04), **licence** (redistributing a GPLv3 binary: licence text, source offer, notices
entry — `THIRD-PARTY-NOTICES.md` has no FFmpeg section today), and **support** (two FFmpeg builds in
the field once a user can override the bundled one).

## 2. The build we would ship (measured)

Taken from the egui payload `dist\` (the same pinned build CI uses, `.github/workflows/windows.yml:17-19`
and `.github/actions/ffmpeg/action.yml`), version `N-129398-gbfce5ca571-20261129`
(BtbN `autobuild-2026-11-29-12-41`, win64-gpl). `docs/FFMPEG_SOURCE.md` already pins the asset and
source URLs.

| Measured | Value |
|---|---|
| `ffmpeg.exe` | 173,051,904 B = 165.0 MiB; SHA-256 `2b2e9be5267f086cbf3922d2aba9e53c116515d915b4f9f0af395feadedf67de` (the pinned `4908ee18…` in CI is the **asset zip**, not the exe) |
| Extra DLLs | **none** — `dumpbin /dependents` lists only Windows system DLLs and the UCRT `api-ms-win-crt-*` set; the build is static |
| `ffprobe.exe` | 172,834,816 B = 164.8 MiB; **not needed at runtime**: every `ffprobe` invocation in `crates\` is inside `#[cfg(test)]` (`ferrous-output/src/es_mux.rs:339,399,506`, `lib.rs:1313`) |
| Licence texts already in `dist\ffmpeg\` | `LICENSE.txt` 35,147 B (GPLv3), `SOURCE.md` 943 B |
| Configure line (read from the binary) | `--enable-gpl --enable-version3`, `libx264`, `libx265`, `libsvtav1`, `libsrt`, `schannel`, `ffnvcodec`; **no** `--enable-nonfree` |
| Encoders pre-flight requires | `libx264` and `aac` are hard FAILs (`ferrous-preflight-ffi/src/checks.rs:336-369`); `h264_nvenc` is a WARN (374-378). This build has all of them |

## 3. The three options

| | **A. Bundle** `ffmpeg.exe` | **B. Require / link** an installed FFmpeg | **C. First-run blocked download** |
|---|---|---|---|
| Payload delta | +165.0 MiB staged (204.9 to 369.9 MiB); zip 98.5 to **161.5 MB actual** (predicted 168.3 from a 69.8 MB deflate entry); installer 61.2 to **114.2 MB actual** (predicted 106.6 from a 45.4 MB LZMA2 proxy) | 0 | 0 in the payload; about 66.6 MiB deflate for the binary alone. The upstream zip (also holds ffprobe/ffplay) is **not measured** |
| Licence | We **redistribute** a GPLv3 binary. Nothing links it — the engine runs it as a child process and writes frames into its stdin — so the duties are about conveying the binary, not about Ferrous's own licence. Ferrous is already GPL-3.0-or-later, so there is no conflict (and even a combined work would be compatible). Duties: ship `LICENSE.txt`, keep the source offer (`FFMPEG_SOURCE.md`, GPLv3 §6), add an FFmpeg section to `THIRD-PARTY-NOTICES.md`. The GPL build is effectively forced: an LGPL build cannot include `libx264`, which the app requires and defaults to, so it would need a code change first | None for us — the user obtains and installs it | We do not redistribute, but we select and hash-verify it and cause a new outbound connection: the consent dialog must link the licence and source, and `PRIVACY.md` must list it. `PRIVACY.md` is not in the Qt payload today |
| First run | Nothing to do; works offline; record/stream succeed immediately | First record/stream fails exactly as today; recovery is manual | Blocking consent + download before the first record; offline, proxy or captive portal means no recording at all |
| Support burden | Lowest after packaging: one pinned build, one version to triage | Highest: "recording doesn't work" is usually "no FFmpeg", and the user's build may lack x264/aac/NVENC or drift after an update | High: downloader, retry/resume UI, proxy/offline messaging, a hash bump per release, and a second storage location (see below) |
| Failure mode | None at first run. Stale binary until the next release; AV false positives on a 165 MiB exe; +70 % download | Not installed, wrong build, wrong PATH, version drift | GitHub/asset removal, hash mismatch, AV quarantine, disk full, partial file, user declines |
| Recovery | Reinstall (or point Settings at another build; the Settings path still wins) | Install a full build, add to PATH or set Settings → Advanced → FFmpeg path, re-run pre-flight | Retry; on repeated failure fall back to the manual route |

Two facts that price the options honestly:

- **B needs no code.** `locate` already implements it, and pre-flight already reports it with a fix
  button that opens Settings → Advanced (`ferrous-preflight-ffi/src/checks.rs:156-158`,
  `ui-qt/preflightbridge.cpp:562-585`).
- **C needs code in two places.** `locate` has no `%LOCALAPPDATA%` step, and an all-users install
  puts the exe under `Program Files`, which a standard user cannot write to. C therefore needs a new
  search path in `ferrous-encode`, a downloader, and a stored, hash-checked copy — none of which
  exists today. The payload does carry `Qt6Network.dll`, so it is feasible.

## 4. What the app needs regardless (the real gap)

**Exists.** `check_ffmpeg` (`crates/ferrous-preflight-ffi/src/checks.rs:224-298`) locates the
binary, runs `-version` and identifies it; a missing binary FAILs with, verbatim:

> `FFmpeg was not found: not in Settings, next to Ferrous Studio, or on PATH.`
> fix: `Install FFmpeg or set its path in Settings.`

`check_encoders` (300-426) then FAILs on a missing `libx264`/`aac` and WARNs without NVENC. The Qt
Pre-flight dialog renders both rows with status, detail and the fix button
(`ui-qt/PreflightDialog.qml:241-320`), and the fix opens Settings → Advanced and focuses
`ffmpeg_path`. `locate.rs:65-115` also reports a stale Settings path as a WARN instead of silently
falling back.

**Missing — three things, all of them the actual bug:**

1. **Nothing runs it.** Pre-flight starts only when the dialog opens (`PreflightDialog.qml:29-36`),
   and the only opener is `View → Pre-flight checks…` (`ui-qt/Main.qml:823`). At launch there is no
   check and no banner.
2. **Nothing gates Start.** `startRecord`, `startStream`, `startReplay` call the engine directly
   (`ui-qt/controlsbridge.cpp:503, 543, 628`; the toolbar and the global-hotkey bridge use the same
   methods). The start is accepted, then fails asynchronously, so the user learns after pressing.
3. **Nothing verifies the payload.** No hash check on a bundled binary: a quarantined or truncated
   `ffmpeg.exe` is reported as "not found" or "could not be started".

**How a user recovers today:** open `View → Pre-flight checks…`, read the FFmpeg row, press its fix
button, set a build with `libx264`/`aac` (and `h264_nvenc` for GPU), re-run pre-flight. This is
documented (`docs/USER-GUIDE.md:65-77, 649`) but is invisible unless the user goes looking.

## 5. Recommendation (for the owner, not a decision I made)

**A — bundle `ffmpeg.exe` only, the same pinned GPL build as egui, not `ffprobe`.** It is the only
option where a clean machine records on first launch; it adds 69.8 MB to a 98.5 MB zip and 45.4 MB
to a 61.2 MB installer, which is a fair price for a beta whose headline feature otherwise does not
work; the licence work is already done for egui (same build, same licence text, same source doc) and
needs only an FFmpeg section in `THIRD-PARTY-NOTICES.md`; and it turns the most common beta report
into silence instead of a triage tree. B reproduces today's failure and moves the cost to every user;
C is a size optimisation that costs a downloader, a consent flow and a new storage location, and it
breaks exactly the offline/corporate machines most likely to bounce off a preview.

Timeline cost: one packaging pass and a re-run of pre-flight steps 5–6, plus the notices entry. It
must be decided **before** the RC is cut: the payload changes, so the freeze rule
(`docs/archive/BETA-RELEASE.md` §5.1) would otherwise force a new RC. It does not touch the engine, so no
validation block becomes unmeasurable — validation day would gain the clean-VM "install, record,
works" case instead of losing it.

## 6. Implementation sketch (option A; no code changed here)

1. `tools/package-qt.ps1`: add `-FfmpegDir` (default `dist`), assert `ffmpeg.exe` there, compare its
   SHA-256 to a pinned constant (the measured `2b2e9be5…`), copy `ffmpeg.exe` into staging plus
   `ffmpeg\LICENSE.txt` and `ffmpeg\SOURCE.md`, add `Assert-StagedFile` calls, and put the hash in
   `verify\launch-summary.txt`. `Compress-Archive` is unchanged.
2. `installer/FerrousQt.iss`: two `#error` guards (`ffmpeg.exe`, `ffmpeg\LICENSE.txt`) next to the
   existing ones (`:44-131`). `[Files]` already ships `{#QtPayload}\*` with `recursesubdirs`
   (`:204`), so the `ffmpeg\` subtree needs no new entry.
3. `ui-qt/CMakeLists.txt`: post-build copy beside `ferrous_qt.exe` so a dev build behaves like the
   package. The payload-parity tool only tracks `ferrous_*_ffi.dll`, so it will not check this —
   keep the three guards in step by hand.
4. `.github/workflows/qt.yml`: add `uses: ./.github/actions/ffmpeg` (same tag/asset/hash) and pass
   `-FfmpegDir $env:FFMPEG_BIN`; add a `qt-deploy-check` assertion for `ffmpeg.exe`.
5. `THIRD-PARTY-NOTICES.md`: FFmpeg section (version, GPLv3, source URLs, "shipped as a separate
   executable, invoked as a process").

**In every option, including B and C** — the fail-loudly part: run `check_ffmpeg` +
`check_encoders` once after startup and show a non-blocking banner when they fail, with the exact
message above and a button to Settings → Advanced; and make
`ControlsBridge::startRecord/startStream/startReplay` refuse with that same message instead of
queueing an output that dies. For C, add a `FAIL` "download incomplete or hash mismatch" and a
`locate` step for the downloaded copy; for B, only the banner and the gate.

**Deltas for the other options:** B = no packaging change at all (items 1–5 vanish). C = a
downloader, a consent dialog, `PRIVACY.md` in the payload, and a new search location in
`ferrous-encode::ffmpeg::locate`.

## 7. Not measured

The upstream FFmpeg zip size; deflate of `ffprobe.exe`; Inno's exact LZMA2 output for this payload
(the 45.4 MB figure is 7-Zip `lzma2 -mx=9` on the binary, Inno uses `lzma2/max` with solid
compression); the egui installer/zip sizes; download time and CDN behaviour for option C.

> `docs/archive/REBUILD-PROGRESS.md` quoted the earlier estimate (zip 98.5 → 166 MB, installer 61 → 111 MB);
> that row was updated on 2026-12-04 with the measured figures in §3.

## Decision

**Chosen: A — bundle `ffmpeg.exe` only (no `ffprobe`), the same pinned GPL build as egui.**
Accepted 2026-12-04. Packaging, the installer guard, the licence staging and the parity check are
implemented; the launch pre-flight and Start gate remain (see the status line above).
