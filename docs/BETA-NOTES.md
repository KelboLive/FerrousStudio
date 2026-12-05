# Ferrous Studio beta — notes for testers

## 1. What this beta is

The new Qt interface around the same engine the 1.1.x app already uses: capture, compositing, NVENC
encoding, audio and Ferrous Link are real. It is pre-release, a preview not a replacement - keep the
classic app for anything you need to keep. Scenes and engine settings now persist in the shell's own
profile (`%APPDATA%\Ferrous\Ferrous Studio Qt Shell`), and the first run can import the classic
profile and collection; the dock layout, TikTok/VST3/browser state and presets persist as before.

## 2. Install and first run

Install with **`FerrousStudio-Qt-<version>-Setup.exe`**: per user, no elevation, into
`%LOCALAPPDATA%\Programs\Ferrous Studio Qt Preview`, with a Start menu folder. Or extract
**`FerrousStudio-Qt-<version>-win64.zip`** and run `ferrous_qt.exe`; it registers nothing, so for the
camera run `regsvr32 /s "<folder>\ferrous_vcam.dll"`, elevated.

**The build is unsigned, on purpose.** SmartScreen will warn and the file will read "Unknown
publisher": compare the SHA-256 with the published hash, then choose **More info → Run anyway**, and
never disable SmartScreen or add an exclusion — the published hash stands in for a signature. The
installer's virtual-camera task needs an administrator prompt; decline it and the camera card
reports `failed`.

First run offers to import settings and the scene collection from the classic app; nothing changes
until **Import**, and **Skip** is remembered. State lives in
`%APPDATA%\Ferrous\Ferrous Studio Qt Shell\` (shell settings, dock layout, TikTok sign-in, VST3 state)
and presets in `%APPDATA%\Ferrous Studio\`. Engine settings and scenes are not written there, so save
a Settings preset if one matters.

## 3. What works

- **Sources:** the engine's catalog (18 kinds on Windows): display (WGC/DXGI), window, game, camera,
  application audio, image, media, text, color, test pattern, nested scene, clone, group, native and
  OBS plugins, browser and Ferrous Link receiver, with the matching pickers.
- **Scenes:** add, remove, rename, reorder, switch live; nested scenes and clones from an import keep
  working.
- **Filters:** the implemented video and audio filters; planned ones are hidden.
- **Transitions:** all eight kinds, collection default plus per-scene override.
- **Mixer:** channels, faders, mute, solo, master, loudness, live devices, per-source audio.
- **Outputs:** record, stream, replay (start/stop, Save), virtual camera, with real completion; a
  failed recording recovers into a new file.
- **Encoders:** a fresh NVIDIA profile picks NVENC (`p3`, no B-frames, Balanced effort: 12.2 → 10.0 %
  3D at 1080p60); the encoder is a picker from the pre-flight probe and **Encoding effort** is
  Auto/Quality/Balanced. A saved or seeded choice is never overridden.
- **TikTok LIVE:** sign in, create the room, hand its key to the stream; chat appears in its dock.
- **OBS import:** one collection per pass; unsupported items are kept as OBS plugin sources.
- **Layout:** 16 docks, save/restore/reset, three themes.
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
- The preview is output only: move and scale from Properties, not by dragging.
- The vertical canvas has a live shared-ring preview, vertical stream destinations and a vertical
  recording companion (`Settings → Record → Also record a 9:16 file`); no vertical-first workspace
  and no TikTok RTMP go-live.
- VST3 routes no audio; plugins run in-process, so a crash takes the shell.
- No multiview output, no Studio Mode; multiview and projectors only edit configuration.
- No templates, scene doctor, loudness advice, watchdog incidents, stream-key validation, automation,
  chat rules or update check.
- HDR and 10-bit are out of scope; all output is SDR 8-bit.
- A GPU reset or driver update is detected and recovered: the engine rebuilds its compositors, the
  shell banners it, and a running recording or stream keeps its output. If a rebuild fails you will
  see that error instead - restart, and tell us which of the two you saw.
- No tab reordering or side bars; a floating dock has its own scene graph.
- Global hotkeys cannot see key-up, so a Soundboard Hold pad fires once; pads play no audio.
- `ffmpeg.exe` ships (pinned GPL build, no `ffprobe`). If it is missing or quarantined, Record and
  Stream are refused before starting; see View → Pre-flight checks.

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

## Sources

`docs/BETA-RELEASE.md`, `docs/QT-PACKAGING.md`, `docs/QT-INSTALLER.md`, `docs/QT-CI.md`,
`docs/KNOWN-ISSUES.md`, `docs/REBUILD-PROGRESS.md`, `README.md`, `ui-qt/ControlsPanel.qml`,
`ui-qt/MixerPanel.qml`, `ui-qt/FiltersPanel.qml`, `ui-qt/TransitionEditor.qml`,
`ui-qt/FirstRunDialog.qml`, `ui-qt/Toolbar.qml`, `ui-qt/TikTokChatDock.qml`, `ui-qt/main.cpp`,
`ui-qt/README.md`, `crates/ferrous-capture/src/wgc.rs`,
`crates/ferrous-diagnostics-ffi/src/bundle.rs`.
