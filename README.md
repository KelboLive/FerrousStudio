<p align="center">
  <img src="docs/icon.png" width="96" alt="Ferrous Studio icon">
</p>

<h1 align="center">Ferrous Studio</h1>

<p align="center"><strong>A lean, fast recording and streaming studio for Windows, written in Rust — a modern successor to OBS Studio.</strong></p>

<p align="center">
  <a href="https://github.com/KelboLive/FerrousStudio/releases/latest"><img src="https://img.shields.io/github/v/release/KelboLive/FerrousStudio?style=for-the-badge&amp;label=Download%20for%20Windows&amp;color=FF7A2F&amp;logo=windows" alt="Download the latest release for Windows"></a>
</p>

<p align="center"><sub>One installer with FFmpeg, the virtual camera and the OBS plugin host included — or use the portable zip.</sub></p>

<p align="center">
  <a href="https://github.com/KelboLive/FerrousStudio/actions/workflows/windows.yml"><img src="https://github.com/KelboLive/FerrousStudio/actions/workflows/windows.yml/badge.svg?branch=main" alt="CI status"></a>
  <a href="https://github.com/KelboLive/FerrousStudio/releases/latest"><img src="https://img.shields.io/github/v/release/KelboLive/FerrousStudio?label=release" alt="Latest release"></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-GPL--2.0--or--later-blue" alt="License: GPL-2.0-or-later"></a>
  <img src="https://img.shields.io/badge/platform-Windows%2010%20%7C%2011-0078D4" alt="Windows 10 and 11">
</p>

<p align="center">
  <a href="#highlights">Highlights</a> ·
  <a href="#features">Features</a> ·
  <a href="#screenshots">Screenshots</a> ·
  <a href="#architecture">Architecture</a> ·
  <a href="#install">Install</a> ·
  <a href="#build-from-source">Build from source</a> ·
  <a href="docs/">Docs</a>
</p>

[![Ferrous Studio in Advanced mode, receiving a game over Ferrous Link with the vertical canvas open](docs/hero.png)](docs/screenshot.png)

<p align="center"><sub>Advanced mode: receiving a game over Ferrous Link, with the vertical canvas laid out for TikTok. Click for the full-size screenshot.</sub></p>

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

> **Status: 1.0.** Used daily on a two-PC setup (gaming PC with an RTX 4070 Ti SUPER sending over Ferrous Link to
> a streaming PC with an RTX 2070 SUPER): GPU compositing, game capture, zero-copy NVENC recording, the replay
> buffer, the vertical canvas and Ferrous Link are tested there. Not yet run on real hardware: VST3 editors,
> the D3D12/Vulkan Video encoders and AMD/Intel zero-copy encoding. Details and test evidence: [`docs/PROGRESS.md`](docs/PROGRESS.md).

## Highlights

| | |
|---|---|
| **Filters on the GPU** | Chroma key, colour correction, scroll, LUTs and the background-removal mask run as GPU passes in the compositor (shaders compile the first time you use a filter). CPU twins stay as the fallback and are tested to give the same picture. |
| **Zero-copy NVIDIA encoding** | Recording, streaming, the replay buffer and Hardware Links of the program picture encode with NVENC inside Ferrous Studio, straight from the canvas texture on the GPU: no picture copied to system memory, no raw frames through a pipe. FFmpeg only muxes and sends. Your rate control, preset, keyframes and B-frames carry over. Settings → Video → *Zero-copy encoding* (on); anything else falls back to the FFmpeg path by itself. |
| **Only the read-back each frame needs** | The GPU path copies the picture back to the CPU only in the form something will use that frame: NV12 for encoders that take it, JPEG's YCbCr for the JPEG Link, nothing for GPU-encoded outputs, and full BGRA only when the preview is due, a transition runs or the virtual camera is on. |
| **Preview straight from the GPU** | With *GPU preview* on, the compositor and the window share one GPU device and the preview is drawn from the canvas texture: nothing comes back to the CPU. Otherwise the GPU draws it at window size and reads back only that. Minimise Ferrous Studio and it costs nothing. |
| **GPU capture** | Display, window and game capture hand each frame to the GPU compositor as a shared texture (synchronised with a shared GPU fence), skipping the copy through system memory, and fall back to the normal path by themselves when something needs the CPU copy. |
| **HDR displays** | On a display in HDR, captures are taken in 16-bit and tone-mapped on the GPU, with Windows' SDR content brightness as white: highlights roll off instead of clipping to flat white. |
| **Sharper downscaling** | Layers shrunk by more than about 1.25:1 (a 4K display on a 1080p canvas) are area-averaged, so fine lines and text stop shimmering. 1:1 and enlarged layers cost nothing extra. |
| **A GPU figure you can trust** | The Performance Monitor reads the card's own utilisation (the same counter RTSS shows) instead of Windows' per-engine counters, which can read far too high. |
| **Window frame rate** | Settings → General: cap Ferrous Studio's own window at 30/60/120/144/240 fps or unlimited, so it doesn't compete with your game for the GPU. Your video's frame rate is unaffected. |
| **Smooth replays and a hardware Link with a quality preset** | Saved replays are joined seamlessly (no hitch at segment joins), and Hardware Links let you pick NVENC P1–P7. |
| **Recording presets and a speed/quality benchmark** | Save named recording presets (built-in *Max quality*, *Balanced*, *Light*, *Small files* are generated for your encoders). The benchmark encodes the same footage with each setting, then reports speed, bitrate and quality (SSIM/PSNR, or VMAF if your FFmpeg has it) and flags the best quality, best value and lightest settings that still keep up in real time. |
| **Tuned encoders** | NVENC two-pass and lookahead, H.264 High profile, AV1 10-bit internals, Quick Sync adaptive I/B, AMF VBAQ, SVT-AV1 visual-quality tune. |
| **Safe Game Capture** | Follows your game with Windows Graphics Capture: no DLL injection, so it is anti-cheat safe. |
| **Source Clone and Track Matte** | Reuse a live source without a second capture; stinger-style transitions with a track matte. |
| **Add Source dialog** | OBS 32-style source picker with categories, existing sources and recently used. |
| **Undo/redo, per-scene transitions, projector and multiview windows, audio sync offset** | Everyday tools that are plugins or workarounds in OBS. |

## Features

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
| **Ferrous Link** | obs-teleport successor: LAN discovery on every network adapter; JPEG made the obs-teleport way (the GPU converts to YCbCr, the Link compresses the planes on every core, optional full colour detail), lossless+alpha, or a hardware codec (NVENC inside Ferrous Studio from the GPU, evenly paced on the receiver); a quality preset, find the sender by computer name, PIN with encryption, a port that stays put across setting changes, live stats |
| **Control** | **Undo/redo** (Ctrl+Z), per-scene transitions, program projector and multiview windows, Global hotkeys, **obs-websocket 5 compatible** API (Stream Deck, Touch Portal, Streamer.bot, TikFinity) |
| **Extensibility** | Native C-ABI plugin system (`docs/PLUGINS.md`); **OBS plugin bridge** for OBS plugin sources (`docs/OBS_PLUGIN_BRIDGE.md`); VST3 |
| **Presets** | **Recording presets** (built-in and your own) and a **speed/quality benchmark** that ranks settings for your PC |
| **Setup** | First-run **benchmark** (encoders, compositor, upload, ingest-server ranking) with separate streaming and recording recommendations; quick auto-config wizard |
| **Organisation** | Profiles, scene collections, **OBS scene-collection import** |
| **Ease of use** | **Simple mode** by default (switch to Advanced any time), empty-state tiles and scene templates, a **pre-flight check** before recording or going live, plain-language errors with fix buttons, Undo toasts, a **Ctrl+K command palette**, a first-run tour and troubleshooting page, an **update check** that points at a newer release, and **Save diagnostics** (a zip of the log, settings with keys/PINs/passwords removed, monitors and encoder results) for bug reports; accessibility: interface zoom, high-contrast theme, colour-blind meters, reduce motion |
| **UI** | Fully modular docks: every card (preview, scenes, sources, mixer, controls, properties, stats, performance, vertical canvas) can be dragged and snapped beside, above, below or into any other dock with a live snap preview, resized, floated, closed and reopened; layout presets, named saved layouts and a layout lock; **custom browser docks** (chat, alerts, activity feeds as live pages, like OBS); **Stats** dock (choose your stats); **Performance Monitor** (per-source CPU/GPU with graphs); layout remembered between sessions |

## Screenshots

Taken from the 1.0 build on the streaming PC (RTX 2070 SUPER), receiving Call of Duty from the gaming PC over
Ferrous Link, with the vertical canvas laid out for TikTok.

| | |
|---|---|
| ![Main window](docs/screenshots/01-main-window.png) **Advanced mode**: preview, sources, Performance Monitor, mixer with monitoring buttons, Stats, Controls and the vertical canvas | ![Themes](docs/screenshots/02-settings-general-themes.png) **Settings → General**: themes, glass effects, animations, window frame rate and accessibility |
| ![Link preset](docs/screenshots/03-ferrous-link-hardware-preset.png) **Ferrous Link** with the Hardware codec and the new NVENC preset (P1–P7) | ![Video](docs/screenshots/04-settings-video.png) **Settings → Video**: canvases, compositor, GPU priority, zero-copy encoding and GPU preview |
| ![Add Source](docs/screenshots/05-add-source.png) **Add Source**: OBS-style picker with recently created sources | ![View menu](docs/screenshots/06-view-menu-docks.png) **View**: every dock, preview rate, browser docks, layout presets and saved layouts |

## Architecture

```
app/                 egui GUI: docks, settings, setup benchmark, wizards, remote-API bridge
crates/
  ferrous-core         scene model, settings, profiles/collections, OBS import, filter configs
  ferrous-capture      sources: WGC, DirectShow/media (FFmpeg), text, browser (CDP), app audio, Link, plugins
  ferrous-render       GPU (wgpu) and CPU compositors, video filters, transitions
  ferrous-audio        WASAPI capture, mixer (6 tracks), audio filters, monitoring
  ferrous-encode       encoder catalog, hardware probe, FFmpeg args, auto-config
  ferrous-output       FFmpeg outputs: record, stream, replay segments, multitrack; MPEG-TS/IVF for GPU-encoded video
  ferrous-nvenc        in-process NVENC fed from the compositor's texture (D3D12 -> D3D11 video processor -> NVENC)
  ferrous-engine       render clock, source cache, outputs, destinations, links, perf accounting
  ferrous-link         Ferrous Link sender/receiver, codecs, discovery, encryption
  ferrous-remote       obs-websocket 5 protocol server
  ferrous-plugin-api   stable C ABI for plugins
  ferrous-plugins      plugin loader/host
  ferrous-sysmon       system, process and Windows GPU counters
  ferrous-bench        setup benchmark and ingest ranking
  ferrous-vst3         VST3 host (load, process, parameters, state, editor window)
  ferrous-vcam         virtual camera frame transport and Windows camera control
  ferrous-vcam-source  the camera's Media Foundation source (COM DLL loaded by Windows' Frame Server)
  ferrous-obs          OBS plugin bridge client and protocol
tools/obs-host       ferrous-obs-host: runs OBS plugin sources on the real libobs
plugins/example      example plugin (gradient source, invert filter, gain filter)
plugins/vst3-test-gain  tiny VST3 effect used to test the VST3 host
```

On NVIDIA, the program picture is encoded inside Ferrous Studio straight from the GPU, as OBS does: the canvas is
copied GPU to GPU into textures shared with a Direct3D 11 device, the GPU's video processor converts it to
NV12 (BT.709), NVENC encodes it, and FFmpeg only muxes the compressed stream. Every other encoder goes
through FFmpeg, the same way OBS uses libavcodec for most of its outputs, which gives one stable interface
to every hardware and software encoder.

## Install

Download `FerrousStudio-<version>-Setup.exe` from [Releases](https://github.com/KelboLive/FerrousStudio/releases)
and run it. It includes FFmpeg, the virtual camera, the OBS plugin host and the example plugin, installs
WebView2 if Windows lacks it, and can add a Windows Firewall rule for Ferrous Link. A portable zip is there too.

Every release also publishes `SHA256SUMS`; check a download with
`Get-FileHash -Algorithm SHA256` or `sha256sum -c SHA256SUMS`. The build provenance can be verified with
`gh attestation verify <file> --repo KelboLive/FerrousStudio`. The bundled FFmpeg build and its exact
source are listed in [`docs/FFMPEG_SOURCE.md`](docs/FFMPEG_SOURCE.md).

## Build from source

### With GitHub Actions (no local setup)

Push this folder to a GitHub repository. The included workflow (`.github/workflows/windows.yml`)
runs the tests, builds the release, bundles FFmpeg (a GPL build with every encoder above), builds the
installer with Inno Setup and uploads both as the `FerrousStudio-windows-x64` artifact. Pushing a `v*` tag
publishes them as a GitHub release.

### Locally on Windows 10 (1903+) or 11

1. Install Rust: <https://rustup.rs> (pick the default MSVC toolchain and install the Visual Studio
   C++ Build Tools when prompted).
2. Get FFmpeg: download `ffmpeg-master-latest-win64-gpl.zip` from
   <https://github.com/BtbN/FFmpeg-Builds/releases>. Put `ffmpeg.exe` next to `ferrous.exe` (shipped as `Ferrous Studio.exe`)
   or on your `PATH`, or set its path in Settings > Advanced.
3. Build and run:
   ```
   cargo run --release -p ferrous
   ```
4. Run the tests (the end-to-end recording test needs FFmpeg on `PATH`):
   ```
   cargo test --workspace --release
   ```

Profiles and scene collections are saved to `%APPDATA%\Ferrous Studio`, and plugins go in `%APPDATA%\Ferrous Studio\plugins` (settings from the older `%APPDATA%\Ferrous` are copied over on first launch). Recordings go to your Videos folder by default.

## What's next

The previous to-do list is done (see "README to-do list" in `docs/PROGRESS.md`). What remains:

- **Run the Windows-only parts on real hardware.** The virtual camera source, VST3 editor windows,
  the D3D12/Vulkan encoders and the OBS host on `obs.dll` all compile for Windows, but haven't run
  on a Windows machine yet.
- **Measure against OBS on real hardware** (same game, same Link or recording) and close what remains.
  The procedure and result template are in [`docs/BENCHMARKS.md`](docs/BENCHMARKS.md).
- **Zero-copy encoding for AMD (AMF) and Intel (Quick Sync)**, the same way as NVENC; those cards use the
  FFmpeg path until then.
- **OBS plugin filters** through the bridge (sources work today).

## License

GPL-2.0-or-later. This project contains no OBS code. The bundled FFmpeg GPL build is GPL-licensed.

Contributions: see [CONTRIBUTING.md](CONTRIBUTING.md). Security reports: [SECURITY.md](SECURITY.md). Privacy: [PRIVACY.md](PRIVACY.md).
