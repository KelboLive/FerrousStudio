<p align="center">
  <img src="docs/icon.png" width="96" alt="Ferrous Studio icon">
</p>

<h1 align="center">Ferrous Studio</h1>

<p align="center"><strong>A lean, fast recording and streaming studio for Windows, written in Rust — a modern successor to OBS Studio.</strong></p>

<p align="center">
  <a href="https://github.com/KelboLive/FerrousStudio/releases/latest"><img src="https://img.shields.io/github/v/release/KelboLive/FerrousStudio?style=for-the-badge&amp;label=Download%20for%20Windows&amp;color=FF7A2F&amp;logo=windows" alt="Download the latest release for Windows"></a>
</p>

<p align="center"><sub>One installer with FFmpeg, the virtual camera and the OBS plugin host included — or use the portable zip.</sub></p>

[![Ferrous Studio in Advanced mode, receiving a game over Ferrous Link with the vertical canvas open](docs/hero.png)](docs/screenshot.png)

<p align="center"><sub>Advanced mode: receiving a game over Ferrous Link, with the vertical canvas laid out for TikTok. Tap for the full-size screenshot.</sub></p>

<p align="center">
  <a href="https://github.com/KelboLive/FerrousStudio/actions/workflows/windows.yml"><img src="https://github.com/KelboLive/FerrousStudio/actions/workflows/windows.yml/badge.svg?branch=main" alt="CI status"></a>
  <a href="https://github.com/KelboLive/FerrousStudio/releases/latest"><img src="https://img.shields.io/github/v/release/KelboLive/FerrousStudio?label=release" alt="Latest release"></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-GPL--2.0--or--later-blue" alt="License: GPL-2.0-or-later"></a>
  <img src="https://img.shields.io/badge/platform-Windows%2010%20%7C%2011-0078D4" alt="Windows 10 and 11">
</p>

<p align="center">
  <a href="#why-ferrous-studio">Why</a> ·
  <a href="#features">Features</a> ·
  <a href="#screenshots">Screenshots</a> ·
  <a href="#architecture">Architecture</a> ·
  <a href="#install">Install</a> ·
  <a href="#build-from-source">Build from source</a> ·
  <a href="docs/GUIDE.md">User guide</a> ·
  <a href="docs/">Docs</a>
</p>

## Why Ferrous Studio?

OBS is the standard, but it spends more CPU, GPU and memory than it needs to, and it makes you hunt
through plugins for things people use every day. Ferrous Studio has one aim: **capture, composite, encode,
record and stream with as little overhead as possible, and still give you the cleanest, smoothest picture
your hardware can produce.** In practice that means:

- **Low resource use first.** A GPU compositor (filters included) with a CPU fallback; in-process NVENC
  straight from the canvas texture; GPU capture; a preview drawn from the GPU; HDR tone-mapping on the GPU;
  memoised static scenes; a capped window redraw rate; and nothing done for windows or previews you aren't
  looking at. Every feature is judged against its cost.
- **Picture quality you can measure.** Every encoder is tuned (two-pass, lookahead, adaptive
  quantisation, 10-bit internals), and a built-in benchmark compares
  settings by speed *and* quality (SSIM/VMAF) so you pick settings from evidence, not guesses.
- **The things OBS needs plugins for, built in.** Source clone, undo/redo, track-matte transitions, vertical
  canvas for TikTok/Shorts, Ferrous Link (a LAN video/audio link between PCs), virtual camera, VST3, and
  safe game capture that never injects into a game.
- **Familiar, not foreign.** obs-websocket 5 compatible (Stream Deck, Touch Portal and Streamer.bot work),
  OBS scene-collection import, and an OBS-style Add Source dialog.

> [!NOTE]
> **Status: 1.0.3.** Used daily on a two-PC setup (RTX 4070 Ti SUPER sending over Ferrous Link to an
> RTX 2070 SUPER): GPU compositing, game capture, zero-copy NVENC recording, the replay buffer, the
> vertical canvas and Ferrous Link. Ferrous Link protocol v4 uses a SPAKE2 PIN handshake, so install
> 1.0.3 on **both** PCs; a 1.0.2 peer gets the existing "different version" message. Not yet run on
> real hardware: VST3 editors, the D3D12/Vulkan Video encoders and AMD/Intel zero-copy. Evidence:
> [`docs/PROGRESS.md`](docs/PROGRESS.md).

<details>
<summary><strong>More technical highlights</strong></summary>

| | |
|---|---|
| **HDR displays** | On a display in HDR, captures are taken in 16-bit and tone-mapped on the GPU, with Windows' SDR content brightness as white: highlights roll off instead of clipping to flat white. |
| **Sharper downscaling** | Layers shrunk by more than about 1.25:1 (a 4K display on a 1080p canvas) are area-averaged, so fine lines and text stop shimmering. 1:1 and enlarged layers cost nothing extra. |
| **A GPU figure you can trust** | The Performance Monitor reads the card's own utilisation (the same counter RTSS shows) instead of Windows' per-engine counters, which can read far too high. |
| **Window frame rate** | Settings → General: cap Ferrous Studio's own window at 30/60/120/144/240 fps or unlimited, so it doesn't compete with your game for the GPU. Your video's frame rate is unaffected. |
| **Smooth replays and a hardware Link with a quality preset** | Saved replays are joined seamlessly (no hitch at segment joins), and Hardware Links let you pick NVENC P1–P7. |
| **Tuned encoders** | NVENC two-pass and lookahead, H.264 High profile, AV1 10-bit internals, Quick Sync adaptive I/B, AMF VBAQ, SVT-AV1 visual-quality tune. |

</details>

## Features

Everything from capture to output, with the tools that are plugins elsewhere built in. Expand the
full list for details.

<details>
<summary><strong>Full feature list</strong></summary>

| Area | What's included |
|---|---|
| **Rendering** | GPU compositor (wgpu: D3D12/Vulkan) with the video filters as GPU passes and a CPU fallback, GPU-resident capture, studio mode, transitions (cut, fade, fade-to-colour, swipe, slide, stinger, **27 luma wipes** or your own wipe image), nested scenes, **source clone** (reuse a live source with its own crop and filters, no second capture), **rotation** (antialiased, with an on-canvas rotate handle) |
| **Vertical canvas** | Second 9:16 canvas with its own per-scene layout, for TikTok, Shorts and Reels, alongside the main canvas |
| **Sources** | Display, window, **game capture** (follows your game, no injection) and **application audio** capture; webcams and capture cards; media files and URLs; images; colour; **text** (from file too); **browser** (headless Edge, transparent); **Ferrous Link**; plugin sources; **OBS plugin sources** (run on your OBS install's libobs); test pattern |
| **Filters** | Chroma key, colour correction, scroll, LUT; RNNoise noise suppression, gate, compressor, limiter, gain; **VST3 effects** (generic editor, plus the plugin's own editor window); plugin filters |
| **Audio** | WASAPI desktop and mic plus per-source channels, 6 tracks, monitoring; **OBS-style animated mixer** (stereo peak/RMS meters with peak hold and clip lights, gliding faders, horizontal or vertical layout); volume and mute saved per source |
| **Encoders** | NVENC, AMF, Quick Sync (H.264/HEVC/AV1), **DirectX 12 Video and Vulkan Video** (H.264/HEVC/AV1 on any GPU whose driver supports them), Media Foundation, x264, x265, SVT-AV1, AOM. Every encoder is test-encoded before it's offered. The canvas can be converted to the encoder's YUV format in Ferrous Studio, multi-threaded, before it reaches FFmpeg (62% less data per frame) |
| **Outputs** | Recording (MKV, MP4, fragmented MP4, MOV, TS, FLV; multitrack; separate recording resolution), streaming (RTMP/RTMPS, SRT, WHIP) with auto-reconnect, **multistream destinations**, **replay buffer** (plus a vertical clip), **virtual camera** (Windows 11) |
| **TikTok** | TikTok LIVE preset, per-session key prompt, vertical canvas output, vertical replay clips |
| **Ferrous Link** | obs-teleport successor: LAN discovery on every network adapter; JPEG made the obs-teleport way (the GPU converts to YCbCr, the Link compresses the planes on every core, optional full colour detail), lossless+alpha, or a hardware codec (NVENC inside Ferrous Studio from the GPU, evenly paced on the receiver); a quality preset, find the sender by computer name, **PIN with SPAKE2 encryption** (protocol v4; install the same build on both PCs), a port that stays put across setting changes, live stats |
| **Control** | **Undo/redo** (Ctrl+Z), per-scene transitions, program projector and multiview windows, Global hotkeys, **obs-websocket 5 compatible** API (Stream Deck, Touch Portal, Streamer.bot, TikFinity) |
| **Extensibility** | Native C-ABI plugin system (`docs/PLUGINS.md`); **OBS plugin bridge** for OBS plugin sources (`docs/OBS_PLUGIN_BRIDGE.md`); VST3 |
| **Presets** | **Recording presets** (built-in and your own) and a **speed/quality benchmark** that ranks settings for your PC |
| **Setup** | First-run **benchmark** (encoders, compositor, upload, ingest-server ranking) with separate streaming and recording recommendations; quick auto-config wizard |
| **Organisation** | Profiles, scene collections, **OBS scene-collection import** |
| **Ease of use** | **Simple mode** by default (switch to Advanced any time), a calmer Advanced layout (one **Project** menu, Record/Stream first, power settings under **More**), empty-state tiles and scene templates, a **pre-flight check** before recording or going live, plain-language errors with fix buttons, Undo toasts, a **Ctrl+K command palette**, **Focus mode**, a first-run tour and troubleshooting page, an **update check** that points at a newer release, and **Save diagnostics** (a zip of the log, settings with keys/PINs/passwords removed, monitors and encoder results) for bug reports; accessibility: interface zoom, high-contrast theme, colour-blind meters, reduce motion, visible keyboard focus, keyboard source navigation and AccessKit names |
| **UI** | Fully modular docks: every card (preview, scenes, sources, mixer, controls, properties, stats, performance, vertical canvas) can be dragged and snapped beside, above, below or into any other dock with a live snap preview, resized, floated, closed and reopened; layout presets, named saved layouts and a layout lock; **custom browser docks** (chat, alerts, activity feeds as live pages, like OBS); **Stats** dock (choose your stats); **Performance Monitor** (per-source CPU/GPU with graphs); layout remembered between sessions |

</details>

## Screenshots

Taken from the 1.0 build on the streaming PC (RTX 2070 SUPER), receiving Call of Duty from the gaming PC over
Ferrous Link, with the vertical canvas laid out for TikTok. Tap any screenshot to open it full size.
The 1.0.3 layout is calmer: **Project** replaces the Profile and Scene Collection menus, Controls
puts Record and Stream first, and the GPU switches live under **Advanced rendering**.

| | |
|---|---|
| [![Main window](docs/screenshots/01-main-window.png)](docs/screenshots/01-main-window.png) **Advanced mode**: preview, sources, Performance Monitor, mixer with monitoring buttons, Stats, Controls and the vertical canvas | [![Themes](docs/screenshots/02-settings-general-themes.png)](docs/screenshots/02-settings-general-themes.png) **Settings → General**: themes, glass effects, animations, window frame rate and accessibility |
| [![Link preset](docs/screenshots/03-ferrous-link-hardware-preset.png)](docs/screenshots/03-ferrous-link-hardware-preset.png) **Ferrous Link** with the Hardware codec and the new NVENC preset (P1–P7) | [![Video](docs/screenshots/04-settings-video.png)](docs/screenshots/04-settings-video.png) **Settings → Video**: canvases and compositor (GPU priority, zero-copy encoding and GPU preview are under **Advanced rendering** in 1.0.3) |
| [![Add Source](docs/screenshots/05-add-source.png)](docs/screenshots/05-add-source.png) **Add Source**: OBS-style picker with recently created sources | [![View menu](docs/screenshots/06-view-menu-docks.png)](docs/screenshots/06-view-menu-docks.png) **View**: every dock, preview rate, browser docks, layout presets and saved layouts |

## Architecture

A Rust workspace: `app` (egui interface), `ferrous-core` (scenes, settings, profiles), `ferrous-capture`
(display, window and game capture; FFmpeg media; browser; Link; plugins), `ferrous-render` (GPU and CPU
compositors), `ferrous-engine` (render clock, sources, outputs), `ferrous-encode`, `ferrous-output` and
`ferrous-nvenc` (encoders, FFmpeg outputs and in-process NVENC), plus `ferrous-link`, `ferrous-remote`,
`ferrous-vst3`, `ferrous-vcam`, `ferrous-obs`, `ferrous-plugins` and `ferrous-sysmon`.

The full crate map, threads and per-frame data flow are in [`docs/ARCHITECTURE.md`](docs/ARCHITECTURE.md);
the measured frame budget and profiling notes are in [`docs/PERFORMANCE.md`](docs/PERFORMANCE.md).

## Install

Download `FerrousStudio-<version>-Setup.exe` from [Releases](https://github.com/KelboLive/FerrousStudio/releases)
and run it. It includes FFmpeg, the virtual camera, the OBS plugin host and the example plugin, installs
WebView2 if Windows lacks it, and can add a Windows Firewall rule for Ferrous Link. A portable zip is there too.

Every release also publishes `SHA256SUMS`; check a download with
`Get-FileHash -Algorithm SHA256` or `sha256sum -c SHA256SUMS`. The build provenance can be verified with
`gh attestation verify <file> --repo KelboLive/FerrousStudio`. The bundled FFmpeg build and its exact
source are listed in [`docs/FFMPEG_SOURCE.md`](docs/FFMPEG_SOURCE.md).

Settings, profiles and scenes live in `%APPDATA%\Ferrous Studio`; recordings go to your Videos folder
by default.

## Build from source

Requires Windows 10 1903+/11, Rust 1.100.0, and FFmpeg on `PATH` or set in Settings → Advanced. Then:

```powershell
cargo run --release -p ferrous
```

The workflow in `.github/workflows/windows.yml` builds, tests and packages every push; a `v*` tag
publishes the installer and portable zip. Local setup, the exact checks and the FFmpeg notes are in
[`CONTRIBUTING.md`](CONTRIBUTING.md).

## What's next

- Run the Windows-only paths on real hardware: the virtual camera, VST3 editors, the D3D12/Vulkan Video
  encoders and the OBS host on `obs.dll`.
- Measure against OBS on real hardware; the procedure is in [`docs/BENCHMARKS.md`](docs/BENCHMARKS.md).
- Zero-copy encoding for AMD and Intel; those cards use the FFmpeg path today.
- OBS plugin filters through the bridge (sources work today).

The detailed work log is in [`docs/PROGRESS.md`](docs/PROGRESS.md).

## License

GPL-2.0-or-later. This project contains no OBS code. The bundled FFmpeg GPL build is GPL-licensed.

Contributions: see [CONTRIBUTING.md](CONTRIBUTING.md). Security reports: [SECURITY.md](SECURITY.md). Privacy: [PRIVACY.md](PRIVACY.md).
