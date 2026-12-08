# Ferrous Studio beta — notes for testers

> **Archived 2026-12-08.** This is the tester note for the Qt shell dogfood build, frozen at
> `df857c8` (tag `qt-dogfood-2026-12-08-b2`). The Qt shell is not the shipping product; the classic
> egui app is, and its note lives in [`BETA-NOTES.md`](BETA-NOTES.md). This file is kept because the
> tag points at an artifact this document describes - do not edit it for the classic app.

## 1. What this beta is

The new Qt interface around the same engine the 1.1.x app already uses: capture, compositing, NVENC
encoding, audio and Ferrous Link are real. It is pre-release, a preview not a replacement - keep the
classic app for anything you need to keep. Scenes and engine settings now persist in the shell's own
profile (`%APPDATA%\Ferrous\Ferrous Studio Qt Shell`), and the first run can import the classic
profile and collection; the dock layout, TikTok/VST3/browser state and presets persist as before.

## 2. Install and first run

Install with **`FerrousStudio-Qt-<version>-Setup.exe`**: per user, no elevation, into
`%LOCALAPPDATA%\Programs\Ferrous Studio Beta` (the Beta identity is deliberate: the classic app keeps
`{autopf}\Ferrous Studio`, and the uninstaller deletes its own `{app}` folder, so the two must not
share one), with a Start menu folder (the app, **Third-Party Notices**, and the uninstaller) and an
optional desktop icon. `/ALLUSERS` installs for everyone under `Program Files`. Or extract
**`FerrousStudio-Qt-<version>-win64.zip`** and run `ferrous_qt.exe`; the zip installs nothing and
registers nothing, so on Windows 11 the virtual camera needs
`regsvr32 /s "<folder>\ferrous_vcam.dll"` once, elevated.

**The build is self-signed, on purpose.** SmartScreen will warn on the Setup you downloaded (and on a
`ferrous_qt.exe` extracted from the zip) and the file will read "Unknown publisher" until you trust
the certificate published with the download: compare its SHA-256 with the hash published next to the
download (`Get-FileHash <file> -Algorithm SHA256`), then choose **More info → Run anyway**. Trusting
the `.cer` (`docs/SIGNING.md`) makes Properties show **Ferrous Studio (Kelbo Live)** and the
signature read **Valid**; it does **not** remove SmartScreen, because a self-signed certificate has no
reputation. Never disable SmartScreen or add an exclusion, and if the hash does not match, do not run
the file. The copy Setup writes into the install folder does not carry the download mark, so the
installed app normally starts without a warning.

A clean Windows 10/11 machine may be missing two runtimes. When the **Visual C++ 2015-2022 x64
runtime** is missing, an all-users install offers it as a task; a per-user install cannot elevate, so
it keeps `redist\vc_redist.x64.exe` beside the app and says so on the Ready page - run that once as
administrator if the shell does not start. The **WebView2 runtime** is needed only by the Browser
dock, and the Ready page names it when it is absent. The **virtual camera** task needs one
administrator approval because Windows loads the camera source from a machine-wide registration;
decline it, or install silently per user, and the rest of the install completes but the VIRTUAL CAMERA
card reports `failed`. The camera API exists only on Windows 11, so the task is not offered on Windows
10. Only one Ferrous install can own that registration at a time: approving the prompt takes it over
from the classic app, and uninstalling the preview removes it - re-run the classic app's **Tools -
Install Virtual Camera** once afterwards if you use it there.

First run offers to import settings and the scene collection from the classic app; nothing changes
until **Import**, and **Skip** is remembered. State lives in
`%APPDATA%\Ferrous\Ferrous Studio Qt Shell\`: the dock layout, the profile store (settings and scenes
in `profiles\` and `collections\` with `active.json`), TikTok sign-in, VST3 state and the browser
profile; presets are shared with the classic app in `%APPDATA%\Ferrous Studio\`, and the engine log is
`%LOCALAPPDATA%\Ferrous\logs\ferrous-studio.log` with `.1`-`.3` rotations.

Uninstalling asks what user data to remove: settings/profiles/scenes/layout, sign-in state, presets
(shared with the classic app), caches, logs and temp scratch. Settings, sign-in and presets are kept
unless you tick them. **Recordings, screenshots, sounds and every output folder are never removed** -
the uninstaller has no path under your Videos folder and no path to a recording you set in Settings.

## 3. What works

- **Sources:** the engine's catalog (18 kinds on Windows): display (WGC/DXGI), window, game, camera,
  application audio, image, media, text, color, test pattern, nested scene, clone, group, native and
  OBS plugins, browser and Ferrous Link receiver, with the matching pickers.
- **Scenes:** add, remove, rename, reorder, switch live; nested scenes and clones from an import keep
  working.
- **Filters:** the implemented video and audio filters; planned ones are hidden.
- **Transitions:** all eight kinds, collection default plus per-scene override. On the GPU compositor a
  transition frame is composed and mixed on the GPU instead of blending on the CPU; a cut still takes
  the plain single-compose path.
- **Canvas:** the program and vertical canvases are editable directly - click to select, drag to move
  with snapping guides, eight resize handles (Shift keeps the aspect), rotate, crop mode, and keyboard
  nudge/rotate/scale. Program edits are written when the gesture ends; vertical edits are staged behind
  Apply/Revert like every other vertical change.
- **Studio Mode:** off by default; when on, the Preview dock shows a live 16:9 preview pane, a preview
  scene selector and a Fade take. It needs the GPU compositor - on the CPU renderer it reports that it
  is unavailable and stays off.
- **Projectors:** program projector windows (up to four, on any display, windowed or fullscreen) draw
  the same program picture the Preview dock shows; one source projector window can show a single
  watched source. Multiview-grid and per-scene projectors are refused with a reason.
- **Soundboard:** pads play audio through the mixer's **SNDBRD** channel (one-shot, loop and hold), with
  Stop all, a Test action and a level meter. Ducking exists in the engine and is live-only (no dock
  control yet).
- **Mixer:** channels, faders, mute, solo, master, loudness, live devices, per-source audio, a master
  monitor (Off/Only/And output) and a brickwall limiter with gain reduction.
- **Outputs:** record, stream, replay (start/stop, Save), virtual camera, with real completion; a
  failed recording recovers into a new file. The Preview dock can also save a PNG snapshot to
  `Pictures\Ferrous Studio`.
- **Update check:** About → **Check for updates** reads the latest GitHub release (user-initiated only,
  no startup request) and links to its page; it never downloads or installs anything.
- **Encoders:** a fresh NVIDIA profile picks NVENC (`p3`, no B-frames, Balanced effort: 12.2 → 10.0 %
  3D at 1080p60); the encoder is a picker from the pre-flight probe and **Encoding effort** is
  Auto/Quality/Balanced. A saved or seeded choice is never overridden.
- **TikTok LIVE:** sign in, create the room, hand its key to the stream; chat appears in its dock.
- **OBS import:** one collection per pass; unsupported items are kept as OBS plugin sources.
- **Layout:** 16 docks, save/restore/reset, three themes.
- **Interface:** the redesigned shell in Graphite, Studio Glass or Broadcast: app bar with the
  command field, Scenes tiles, Sources tree, an H|V preview whose Vertical pane is the engine's
  zero-copy 9:16 frame, tally-key Controls (record/replay/camera are keys, not switches), the data
  docks, and the recovery dialogs. Source **Properties** and **Filters** open from the Sources row
  menu (`⋯`) or by double-clicking the source, not from a permanent column.
- **Remote control:** obs-websocket v5 on `ws://`, 36 request types.

## 4. Known limits

- Settings and scenes persist in the shell's own profile (`%APPDATA%\Ferrous\Ferrous Studio Qt
  Shell`), saved 1 s after an apply and 2 s after a collection edit. Mixer solo/master and a live
  device switch are runtime-only.
- Add Source is generated from the engine's own catalogue of eighteen kinds: display capture (two
  paths - WGC and a DXGI Desktop Duplication prototype), window, game, video device (camera),
  application audio, image, media, text, colour, test pattern, scene, clone, group, OBS plugin,
  browser and Ferrous Link receiver. The pickers enumerate real monitors, windows, cameras and
  audio devices; nothing in that menu is a placeholder.
- The canvases are direct-editable, with two stated limits: a group moves on canvas but does not
  resize or rotate there (the engine gives a group no picture box; use Properties for its scale), and a
  source whose stored size is unknown keeps position-only editing.
- No multiview **grid** output: the Multiview dock edits configuration and draws a schematic, and only
  program projectors (and one watched-source projector) render. Scene and multiview-grid projectors
  refuse with the engine's reason. Studio Mode is implemented and off by default; on the CPU compositor
  it is unavailable by design.
- The vertical canvas has a live shared-ring preview, vertical stream destinations and a vertical
  recording companion (`Settings → Record → Also record a 9:16 file`); no vertical-first workspace
  and no TikTok RTMP go-live.
- VST3 routes no audio; plugins run in-process, so a crash takes the shell.
- No templates, scene doctor, loudness advice, watchdog incidents, stream-key validation, automation,
  chat rules or Help menu. The update check is the unsigned GitHub releases check only: it has no
  startup request, no download/install, and the signed-manifest path is not wired.
- HDR and 10-bit are out of scope; all output is SDR 8-bit.
- A GPU reset or driver update is detected and recovered: the engine rebuilds its compositors, the
  shell banners it, and a running recording or stream keeps its output. If a rebuild fails you will
  see that error instead - restart, and tell us which of the two you saw.
- No tab reordering or side bars; a floating dock has its own scene graph.
- Global hotkeys cannot see key-up, so a Soundboard Hold pad bound to a global hotkey fires once; press
  the on-screen pad for a true hold. Pads play through the SNDBRD mixer channel, but ducking has no dock
  control yet and the engine has no per-pad stop (a stop re-issues the play with the stop rule).
- `ffmpeg.exe` ships (pinned GPL build, no `ffprobe`). If it is missing or quarantined, Record and
  Stream are refused before starting; see View → Pre-flight checks.
- The virtual camera needs Windows 11 (it is a Media Foundation camera source registered machine-wide),
  so on Windows 10 the VIRTUAL CAMERA card reports `failed` and setup offers no registration.
  DirectShow-only apps never see it, at any bitness, and only one Ferrous install owns the
  registration at a time (uninstall the preview, then re-run the classic app's Tools - Install
  Virtual Camera).

## 5. How to report a bug

Attach:

1. **The build.** The engine chip text (hover it in the toolbar) and the SHA-256 of `ferrous_qt.exe`.
2. **The steps and a screenshot.** Numbered, expected versus actual, always or once, plus a picture of
   the message.
3. **The logs.** **View → Save diagnostics…** previews every file, then writes one local zip to
   `Documents\Ferrous Studio\Diagnostics\diagnostics-YYYYMMDD-HHMMSS.zip`. It never uploads; attach it
   yourself. It holds redacted settings and state, the environment allow-list and the log tail.
   The log itself is `%LOCALAPPDATA%\Ferrous\logs\ferrous-studio.log` with `.1`–`.3` rotations, and the
   app prints that path at startup as `engine log: …`.

Set `FERROUS_PERF_LOG=1` (per-frame pipeline line), `FERROUS_GPU_STATS=1` (GPU timings),
`FERROUS_CAPTURE_STATS=1` (capture delivered/dropped) or `FERROUS_STARTUP_LOG=1` (startup phases)
before reproducing, and attach the newer log.

**A recording made with the GPU encoder should hold 60 fps** on the 1080p60 canvas: set the encoder
to `h264_nvenc` and read Stats. A dropped frame is one the engine skipped because the encoder fell
behind; Stats reports it as `encoder_drops`, and more than 5 per minute is worth reporting.

Never include a stream key, TikTok session, password or PIN.

## 6. What we are listening for

1. **Does it stream for thirty minutes without a stall?** Start a recording and a stream, leave them,
   then stop and wait for both cards to reach `IDLE`. Tell us about a preview that stops updating, a
   collapsing bitrate, or a file that never finalises.
2. **Does a source survive a device loss?** Pull a monitor cable, sleep and wake, or let a driver
   update land while Display Capture is live. It should come back on its own - the engine rebuilds
   and the shell banners it. Tell us if it does not, and what the banner said.
3. **Is the layout usable after a restart?** Arrange the docks as you work, close, reopen, and check
   the workspace came back.

## 7. What changed since the last notes (2026-12-07)

The previous notes were written against an earlier tree. These are the user-visible changes since
then; each names the document that carries the detail and the evidence, and what has not been proven
yet.

- **Studio Mode implemented** (off by default, 16:9 live preview pane, preview scene selector, Fade
  take; unavailable on the CPU compositor). Evidence: `docs/wip/ui-parity/STUDIO-MODE.md`, capture
  `studio-mode-1440x725.png`. Still owed: the on/off `gpu-probe` series on a quiet desktop.
- **Projector windows implemented**: up to four program projectors on the shared ring (windowed or
  fullscreen, one lease per window plus the Preview dock, up to the engine's four), and one source
  projector window. Scene/multiview-grid projectors refuse with a reason. Evidence:
  `docs/wip/ui-parity/PROJECTOR-OUTPUT.md`, `SOURCE-PROJECTOR.md`; verify cases 165-168 and 446-447.
  Still owed: a real second display, fullscreen/Esc, unplug-display and the four-state GPU series.
- **Transitions moved to a GPU mix** on the GPU compositor: three full-canvas passes per transition
  frame (plus one overlay for a stinger or matte), replacing the CPU blend that read back both frames
  and re-composed the result; a cut stays single-compose. Evidence:
  `docs/wip/ui-parity/TRANSITIONS-GPU.md` and its unit tests. Still owed: the live four-state
  `gpu-probe` series and the owner's GPU-budget product decision (`GPU-BUDGET.md` lists P1-7 as
  rejected; it was recorded 2026-12-07 as implemented with the reclassification pending, because the
  counters show fewer read-backs and no CPU round-trip but no per-engine series exists yet).
- **Canvas editing implemented on both canvases** (select, drag + snapping, eight handles, rotate, crop,
  keyboard nudges). Groups are move-only on canvas; the vertical surface stages behind Apply. Evidence:
  `docs/wip/ui-parity/CANVAS-EDITING.md`, captures `canvas-edit-program.png`,
  `canvas-edit-vertical.png`, smoke 438-447.
- **Soundboard pads now play audio** through the SNDBRD mixer strip (one-shot/loop/hold, Stop all,
  Test, meter), with the fake 1.4 s test timer gone and the playing list polled at 4 Hz. Evidence:
  `docs/wip/ui-parity/SOUNDBOARD-PLAYBACK.md`; `ferrous-ffi` soundboard tests pass and the header is
  regenerated. Still owed before release: an audible run on a real output device (a pad through the
  strip, ducking, formats) - the unit tests prove the queue, not the speakers.
- **Update check shipped** in About: one user-initiated request to the GitHub releases API, a numeric
  version compare, drafts/prereleases ignored, a complete reason on failure, and an "Open release
  page" link. No startup request, no download/install. Evidence: `docs/wip/ui-parity/UPDATE-CHECK.md`.
  The signed-manifest path (`ferrous-update-ffi`) still has no published URL or key.
- **Snapshot and mixer additions:** the Preview dock can save a PNG to `Pictures\Ferrous Studio`; the
  mixer gained a master monitor (Off/Only/And output) and a brickwall limiter with gain reduction, so
  the "no limiter field" row in older notes is stale. Evidence:
  `docs/wip/ui-parity/AUDIO-MASTER-LIMITER.md`.

**Scope note (owner decision, not mine):** `docs/BETA-RELEASE.md` §1.2 still lists Studio Mode,
projector output and the transitions GPU mix as *post-beta*. They are implemented in this tree, but a
cut ships them only if the owner lifts that decision and re-verifies the packaged build. If the cut
excludes them, delete the matching paragraphs here rather than shipping a note that promises them.

**Still owed for the beta** (also in `docs/RELEASE-CHECKLIST.md`): a full `--verify` on the frozen
packaged build; a 30-minute packaged A/V soak on that artifact; `bench-all` Quick/Full/Soak with a
recorded baseline; a live RTMP ingest (local listener plus a real service key) with receiver `ffprobe`;
clean-VM install/uninstall and coexistence; the 30-minute Link soak; and the hardware/a11y matrix
(AMD/Intel GPUs, real TDR, mixed DPI, 4K, NVDA, Windows 10) where every unrun row is marked **untested**,
not passed.

## Sources

`docs/BETA-RELEASE.md`, `docs/RELEASE-CHECKLIST.md`, `docs/QT-PACKAGING.md`, `docs/QT-INSTALLER.md`,
`docs/QT-CI.md`, `docs/KNOWN-ISSUES.md`, `docs/REBUILD-PROGRESS.md`, `docs/wip/ui-parity/` (the lane
docs named above), `README.md`, `ui-qt/ControlsPanel.qml`,
`ui-qt/MixerPanel.qml`, `ui-qt/FiltersPanel.qml`, `ui-qt/TransitionEditor.qml`,
`ui-qt/FirstRunDialog.qml`, `ui-qt/Toolbar.qml`, `ui-qt/TikTokChatDock.qml`, `ui-qt/main.cpp`,
`ui-qt/README.md`, `crates/ferrous-capture/src/wgc.rs`,
`crates/ferrous-diagnostics-ffi/src/bundle.rs`.
