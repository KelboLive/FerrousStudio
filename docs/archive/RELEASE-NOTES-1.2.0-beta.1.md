# Ferrous Studio 1.2.0-beta.1

Ferrous Studio 1.2.0-beta.1 is the first beta of the new Ferrous Studio shell. The interface is new —
a dockable Qt Quick workspace with scenes, sources, a programme/preview pair, a mixer, a vertical
canvas and a browser — but everything under it is the engine the 1.1.x app already runs: the same
capture, the same GPU compositor, the same zero-copy NVENC path, the same audio pipeline and the same
Ferrous Link. Nothing here is a mock-up behind glass; if a control is on screen, it drives the engine.

This is a beta, so treat it as one. Keep the classic 1.1.x app for anything you need to keep, expect
rough edges, and expect the list below to be the honest boundary of what has been proven and what has
not. Your scenes and settings live in the new shell's own profile, and the first run can import them
from the classic app, so you can try it without giving anything up. What we need from you is in
**How to report a problem** at the end.

## What you can do

**Capture.** Display capture (Windows Graphics Capture, plus the DXGI Desktop Duplication path), window
and game capture, video devices (cameras and capture cards), application audio, images, media, text,
colour and test patterns, a browser dock and a Ferrous Link receiver. Every picker enumerates your
real monitors, windows, cameras and audio devices. Display and camera sources carry stable ids, so a
rearranged desktop does not silently retarget a saved scene.

**Scenes, sources and transitions.** Add, remove, rename, reorder and switch scenes; nested scenes and
clones from an import keep working. Sources are edited in a generated Properties panel, and both the
programme and the vertical canvas are directly editable: click to select, drag to move with snapping
guides, eight resize handles, rotate, crop, and keyboard nudge/rotate/scale. Eight transition kinds
are available, with a collection default and a per-scene override. Studio Mode is off by default; when
you turn it on the Preview dock becomes a live preview/programme pair with a preview scene selector and
a Fade take (it needs the GPU compositor, and says so on the CPU renderer).

**Two canvases.** The 16:9 programme is the main canvas. The vertical canvas is a real second 9:16
canvas with its own placement per scene, a live preview in the Vertical dock and the H|V switch, its
own stream destinations and an optional companion recording (`Settings → Record → Also record a 9:16
file`). The Preview dock can save a PNG snapshot to `Pictures\Ferrous Studio`.

**Recording and streaming.** Record to the folder you choose, run the replay buffer, and run the
virtual camera. Stream to a custom RTMP/RTMPS endpoint with an encoder of your choice — NVENC on
NVIDIA, libx264 otherwise — with a bitrate hint and reconnect handling. A fresh NVIDIA profile picks
the measured low-GPU NVENC profile (`p3`, no B-frames, Balanced effort: 12.2 → 10.0 % 3D at 1080p60 at
the same bitrate), and a saved choice is never overridden. A failed recording recovers into a new
segment without touching the failed file; a GPU reset is detected and the output keeps running where
it can.

**Ferrous Link.** Send the programme, a scene or one source to a second PC and use it there as a
capture source. JPEG, lossless and hardware (NVENC) links are available, a still picture is held
instead of re-encoded, the receiver's quality is shown live, and Reset clears the quality window. The
two-machine pair has not been run with this build yet — see the limits.

**Projectors.** Open up to four programme projector windows, on any display, windowed or fullscreen,
plus one source projector that shows a single watched source.

**Audio.** A mixer with channels, faders, mute, global solo, a master strip, per-source audio, live
device switching and a per-track loudness meter with a verdict and a target. The master has a monitor
mode and a brickwall limiter with gain reduction. The soundboard plays one-shot, loop and hold pads
through the SNDBRD channel, with Stop all, Test and a level meter.

**Filters.** The implemented video and audio filters, with a chain editor and named presets. Parameters
commit when you release a control.

**From OBS.** Import a collection with a preview first: unsupported items are listed with a reason and
kept as OBS plugin sources rather than dropped. OBS plugin sources render the plugin's own property
tree and run in an out-of-process host beside the shell (OBS Studio 30-32 required). The VST3 dock can
load a plugin and embed its editor; it routes no audio yet.

**Settings, diagnostics and updates.** An eight-tab Settings window generated from the engine's
schema, with search, validation, a staged diff before Apply, and presets. Global hotkeys with conflict
detection. Remote control (obs-websocket v5, 36 request types, `ws://`). First-run migration from the
classic app. **Report a problem** writes one local diagnostics zip, and **About → Check for updates**
reads the latest GitHub release only — it never downloads or installs anything.

## What is new since 1.1.6

1.1.6 was the last release of the classic shell. Everything in this build is new to a 1.1.6 user, and
the work landed in five batches:

**The pipeline underneath.** The engine was rebuilt under the old shell first: encoder session groups
and one shared NV12 conversion ring, NVENC pool and look-ahead sizing, GPU media frames with no staging
read-back, compose at output resolution for encoder-only outputs, damage/tile compositing and a static
layer atlas, fused NV12 scaling and fused filter passes, and counters for every pass, copy and
read-back. Recording and streaming now share one hand-off where the outputs are identical, and a
device loss or a failed segment recovers instead of ending the session. The six-scene pipeline budget
and the render matrix make those numbers repeatable.

**The shell.** The Qt Quick shell talks to the same engine over a C ABI: async start, the
shared-texture preview at 60 fps, KDDockWidgets layout persistence (16 docks, saved and validated),
engine-backed scenes/sources/properties/controls/mixer/stats/performance/filters, a WebView2 browser
dock, TikTok and chat docks with a stream-key hand-off that never echoes the key, a VST3 dock that
embeds the plugin's editor, a schematic-then-live vertical canvas, remote control, global hotkeys,
first-run migration, and the Setup / Pre-flight / OBS-import / diagnostics dialogs.

**The 2026-12-07 batch.** Preview C1/C2 cut the pane from two presents per paint to 1.16 and the
window from 95–98 to 35–37 fps against a 30 fps ring; studio mode stopped forcing a programme
read-back; the mixer gained the loudness verdict, target and peaks warning; the status bar gained a
Loudness · Dropped · Network · Encoder row; the tray, Report a problem, drag-and-drop and paste-image
landed; the preview's offscreen corner mask was removed; Link idle-hold and stale-job drop were
measured (C5: 252 pictures skipped while idle; C4 under load: 327 frames skipped by the newest-wins
policy, hand-off p95 195 ms, zero unexpected disconnects); and the dogfood build was pinned and
packaged.

**The finish batch.** Studio Mode wired end to end, programme and source projector windows, direct
canvas editing on both canvases, soundboard playback through the mixer, the OBS plugin UI, the
accessibility/DPI pass (text size 100–225 %, window clamping, keyboard reordering, 140 focus stops
with 0 unnamed, contrast ≥ 4.5:1), the audio master monitor and limiter, the Stats ENCODE counter, the
GitHub update check, and the Settings staged-diff rail.

**Packaging.** One manifest drives the staged payload, the installer's compile-time guard and the
payload audit; the pinned GPL `ffmpeg.exe` ships beside the shell; the installer defaults to a
per-user, no-elevation install and keeps recordings on uninstall; and the build is signed with a
self-signed certificate and published with a SHA-256.

## Known limitations

These are decisions or owed evidence, not surprises. Each line points at the document that carries
the detail.

- **One machine is evidenced.** Everything here has run on a single RTX 4070 Ti SUPER / Windows 11 PC.
  AMD and Intel GPUs, hybrid laptops, Windows 10, 4K, mixed DPI and a CPU-only machine are untested,
  not "supported". [`SUPPORTED-CONFIGURATIONS.md`](qt/SUPPORTED-CONFIGURATIONS.md)
- **No real streaming service has been used.** The ingest path is proven against a local RTMP listener
  only; whether Twitch or YouTube accepts the stream is owed. [`PRODUCT-DECISIONS.md`](qt/PRODUCT-DECISIONS.md)
  #12
- **Ferrous Link has not run between two PCs with this build.** One host, including deliberately
  starved CPUs, has been measured. [`PRODUCT-DECISIONS.md`](qt/PRODUCT-DECISIONS.md) #11
- **Projector fullscreen on a second display is unproven.** Projector windows open and draw here; a
  second-display fullscreen, Esc and unplug run is owed. [`wip/ui-parity/PROJECTOR-OUTPUT.md`](wip/ui-parity/PROJECTOR-OUTPUT.md)
- **The update check only notifies.** There is no signed update manifest and no download/install step.
  [`UPDATE-CHANNEL.md`](../UPDATE-CHANNEL.md)
- **TikTok sign-in is provider-limited.** Account linking and Go Live go through Streamlabs in the
  browser; the 6-digit code from the design mock-ups is not available. `GUIDE.md` §8
- **Camera, real OBS and a virtual-camera consumer are untested.** The pickers enumerate them; the
  release matrix has not opened them. `KNOWN-ISSUES.md` KI-30, `SUPPORTED-CONFIGURATIONS.md`
- **The soundboard's audible output is unverified.** The mixer strip and queue are tested; a real
  output device, ducking and format coverage are owed. `DOGFOODING.md` §2.10
- **VST3 routes no audio**, and an in-process plugin crash takes the shell. `KNOWN-ISSUES.md` KI-13
- **Docks have KDDockWidgets limits**: no tab reordering, no side bars, and a floating dock has its own
  scene graph. `KNOWN-ISSUES.md` KI-20
- **Remote control is plain `ws://` only**, with no Studio Mode request types. `KNOWN-ISSUES.md` KI-17/KI-18
- **A device loss recovers; a repeated loss falls back to the CPU compositor** until the app is
  restarted. `KNOWN-ISSUES.md` KI-05
- **Mixer solo and master gain are runtime-only.** `KNOWN-ISSUES.md` KI-12
- **The virtual camera needs one administrator approval** and is Windows 11 only (build 22000+), because
  Windows loads a machine-wide Media Foundation registration. On Windows 10 the card reports `failed`
  and setup offers no registration. `KNOWN-ISSUES.md` KI-29

### Not yet

These three are deliberately out of this build; each has a decision or design of record, so a report
is a request for a feature, not a bug.

- **Multiview live grid.** The Multiview dock edits and previews the configuration; the rendered N-up
  grid is the next tier and is measurement-gated. [`PRODUCT-DECISIONS.md`](qt/PRODUCT-DECISIONS.md) #6,
  [`wip/perf/MULTIVIEW-DESIGN.md`](wip/perf/MULTIVIEW-DESIGN.md)
- **Filters before/after preview.** The approved design reuses the existing preview target; the pane
  is not built. [`wip/ui-parity/FILTERS-AB.md`](wip/ui-parity/FILTERS-AB.md)
- **Per-scene and multiview-grid projector targets.** Only programme and source projectors open; a
  scene target needs the per-scene ring set. [`DESIGN-PROJECTOR.md`](DESIGN-PROJECTOR.md) §5

## How to install and verify

The installer is **`FerrousStudio-Qt-1.2.0-beta.1-Setup.exe`** and installs **per user** with no
elevation into `%LOCALAPPDATA%\Programs\…`, with a Start-menu folder and an optional desktop icon.
`/ALLUSERS` installs for everyone under Program Files. Add/Remove lists it as **Ferrous Studio
1.2.0-beta.1 (Preview Build)**. The portable **`FerrousStudio-Qt-1.2.0-beta.1-win64.zip`** installs
nothing and registers nothing; run `ferrous_qt.exe` from inside the extracted folder.

Requires **Windows 10 version 1903 (build 18362) or newer**, 64-bit. Windows 11 is recommended: the
virtual camera needs it, and it is the only OS this build has been exercised on.

**The Setup is signed with a self-signed certificate, not a public one.** Windows SmartScreen will
still warn on first run and the file will read "Unknown publisher", because reputation is tied to a
public certificate. Verify the download before running it:

```powershell
Get-FileHash .\FerrousStudio-Qt-1.2.0-beta.1-Setup.exe -Algorithm SHA256
```

Compare the result with the SHA-256 published next to the download (case does not matter). If it
matches, choose **More info → Run anyway**. If it does not, do not run the file. Never disable
SmartScreen or add a folder exclusion — the warning is correct for this build, and the hash is what
makes it safe to proceed. The same applies to a `ferrous_qt.exe` extracted from the zip.

First run offers to import settings and the scene collection from the classic app; nothing changes
until you press Import, and Skip is remembered. A good first check is: the engine chip reports ready,
the Preview shows a moving first frame, and **View → Pre-flight checks** resolves `ffmpeg.exe` and
names an encoder. If the VC++ 2015–2022 x64 runtime is missing, a per-user install keeps
`redist\vc_redist.x64.exe` beside the app and the Ready page says so; run it once as administrator if
the shell does not start. The WebView2 runtime is needed only by the Browser dock.

Uninstalling asks which categories of user data to remove. **Recordings, screenshots, sounds and every
output folder are never removed**, and a silent uninstall keeps settings unless `/CLEAN=1` is passed.

More detail, and the one-sitting tester pass: [`DOGFOODING.md`](DOGFOODING.md). Signing details:
[`SIGNING.md`](../SIGNING.md).

## How to report a problem

Use **View → Session → Report a problem…** (or the command palette). It shows exactly what will be
included — file names, sizes and the redacted field names — before anything is written. **Save
bundle** writes one `.zip` to `Documents\Ferrous Studio\Diagnostics\` and selects it in Explorer;
**Open GitHub issues** opens the tracker. Nothing is uploaded by the app: there is no telemetry, no
crash upload and no account, and the bundle leaves your machine only because you attach it yourself.

Attach, in one report:

1. **The build.** The engine chip text and the SHA-256 of `ferrous_qt.exe`.
2. **The steps and a screenshot.** Numbered, expected versus actual, always or once.
3. **The diagnostics zip.** Open it first if you like — it is redacted, but log lines and paths can
   contain your user name.

If you can reproduce it, set `FERROUS_PERF_LOG=1` (per-frame pipeline line), `FERROUS_GPU_STATS=1`
(GPU timings) or `FERROUS_CAPTURE_STATS=1` (capture delivered/dropped) before trying again and attach
the newer log. **Never include a stream key, destination key, TikTok session, password, PIN or token**
— the bundle redacts them, your notes and screenshots do not.
