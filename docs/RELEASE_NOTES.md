# Ferrous Studio 1.0.0

**A lean, fast recording and streaming studio for Windows, written in Rust: a modern successor to OBS Studio.**

Download **FerrousStudio-1.0.0-Setup.exe** and run it (Windows 10 1809 or later, 64-bit). Everything it needs is included: FFmpeg with every encoder, the virtual camera, the OBS plugin host and an example plugin, with the C runtime built into the exe. Prefer no installer? Use the portable zip and run `Ferrous Studio.exe`.

Upgrading from Ferrous: your settings, profiles, scenes and plugins are copied over on first launch.

![Ferrous Studio 1.0](https://raw.githubusercontent.com/KelboLive/FerrousStudio/main/docs/screenshots/01-main-window.png)

## What it does

Ferrous Studio captures, composites, encodes, records and streams on Windows with as little overhead as possible, and still gives you the cleanest, smoothest picture your hardware can produce. Every feature is judged against its cost.

- **Low resource use first.** A GPU compositor (filters included) with a CPU fallback; on NVIDIA, encoding inside Ferrous Studio straight from the GPU, with FFmpeg only writing the file or sending the stream; only the read-back each frame actually needs; GPU capture; a preview drawn straight from the GPU; HDR tone-mapping on the GPU; memoised static scenes; a capped window redraw rate; and no work done for windows or previews you aren't looking at.
- **Picture quality you can measure.** Every encoder is tuned (two-pass, lookahead, adaptive quantisation, 10-bit internals), and a built-in benchmark compares settings by speed *and* quality (SSIM/VMAF) so you pick settings from evidence, not guesses.
- **The things OBS needs plugins for, built in.** Source clone, undo/redo, track-matte transitions, a vertical canvas for TikTok/Shorts, Ferrous Link (a LAN video/audio link between PCs), virtual camera, VST3, and safe game capture that never injects into a game.
- **Familiar, not foreign.** obs-websocket 5 compatible (Stream Deck, Touch Portal and Streamer.bot work), OBS scene-collection import, and an OBS-style Add Source dialog.

## Features

| Area | What's included |
|---|---|
| **Rendering** | GPU compositor (wgpu: D3D12/Vulkan) with the video filters as GPU passes and a CPU fallback, GPU-resident capture, studio mode, transitions (cut, fade, fade-to-colour, swipe, slide, stinger, 27 luma wipes or your own wipe image), nested scenes, **source clone** (reuse a live source with its own crop and filters, no second capture), **rotation** (antialiased, with an on-canvas rotate handle) |
| **Vertical canvas** | Second 9:16 canvas with its own per-scene layout, for TikTok, Shorts and Reels, alongside the main canvas |
| **Sources** | Display, window, **game capture** (follows your game, no injection) and **application audio** capture; webcams and capture cards; media files and URLs; images; colour; **text** (from file too); **browser** (headless Edge, transparent); **Ferrous Link**; plugin sources; **OBS plugin sources** (run on your OBS install's libobs); test pattern |
| **Filters** | Chroma key, colour correction, scroll, LUT; RNNoise noise suppression, gate, compressor, limiter, gain; **VST3 effects** (generic editor, plus the plugin's own editor window); plugin filters |
| **Audio** | WASAPI desktop and mic plus per-source channels, 6 tracks, monitoring; **OBS-style animated mixer** (stereo peak/RMS meters with peak hold and clip lights, gliding faders, horizontal or vertical layout); volume and mute saved per source |
| **Encoders** | NVENC, AMF, Quick Sync (H.264/HEVC/AV1), **DirectX 12 Video and Vulkan Video** (H.264/HEVC/AV1 on any GPU whose driver supports them), Media Foundation, x264, x265, SVT-AV1, AOM. Every encoder is test-encoded before it's offered. The canvas can be converted to the encoder's YUV format in Ferrous Studio, multi-threaded, before it reaches FFmpeg (62% less data per frame) |
| **Outputs** | Recording (MKV, MP4, fragmented MP4, MOV, TS, FLV; multitrack; separate recording resolution), streaming (RTMP/RTMPS, SRT, WHIP) with auto-reconnect, **multistream destinations**, **replay buffer** (plus a vertical clip), **virtual camera** (Windows 11) |
| **TikTok** | TikTok LIVE preset, per-session key prompt, vertical canvas output, vertical replay clips |
| **Ferrous Link** | obs-teleport successor: LAN discovery on every network adapter; JPEG made the obs-teleport way (the GPU converts to YCbCr, the Link compresses the planes on every core, optional full colour detail), lossless+alpha, or a hardware codec (NVENC inside Ferrous Studio from the GPU, evenly paced on the receiver); a quality preset, find the sender by computer name, PIN with encryption, a port that stays put across setting changes, live stats |
| **Control** | **Undo/redo** (Ctrl+Z), per-scene transitions, program projector and multiview windows, global hotkeys, **obs-websocket 5 compatible** API (Stream Deck, Touch Portal, Streamer.bot, TikFinity) |
| **Extensibility** | Native C-ABI plugin system, **OBS plugin bridge** for OBS plugin sources, VST3 |
| **Presets** | **Recording presets** (built-in and your own) and a **speed/quality benchmark** that ranks settings for your PC |
| **Setup** | First-run **benchmark** (encoders, compositor, upload, ingest-server ranking) with separate streaming and recording recommendations; quick auto-config wizard |
| **Organisation** | Profiles, scene collections, **OBS scene-collection import** |
| **Ease of use** | **Simple mode** by default (switch to Advanced any time), empty-state tiles and scene templates, a **pre-flight check** before recording or going live, plain-language errors with fix buttons, undo toasts, a **Ctrl+K command palette**, a first-run tour and troubleshooting page; accessibility: interface zoom, high-contrast theme, colour-blind meters, reduce motion |
| **UI** | Fully modular docks: every card (preview, scenes, sources, mixer, controls, properties, stats, performance, vertical canvas) can be dragged and snapped beside, above, below or into any other dock with a live snap preview, resized, floated, closed and reopened; layout presets, named saved layouts and a layout lock; **custom browser docks** (chat, alerts, activity feeds as live pages, like OBS); **Stats** dock (choose your stats); **Performance Monitor** (per-source CPU/GPU with graphs); layout remembered between sessions |

## New in 1.0

- **Renamed to Ferrous Studio.** Settings, profiles, scenes and plugins are copied from `%APPDATA%\Ferrous` to `%APPDATA%\Ferrous Studio` on first launch (the old folder is left as it was). The virtual camera is now "Ferrous Studio Virtual Camera".
- **Windows installer** with everything included: FFmpeg (GPL build with every encoder), the virtual camera, the OBS plugin host, the example plugin, the C runtime built into the exe, WebView2 installed where it's missing, and an optional Windows Firewall rule for Ferrous Link. A portable zip is published alongside it.
- **Preview straight from the GPU** (Settings → Video → *GPU preview*): the compositor and the window share one GPU device, so the preview is drawn from the canvas texture with no copy back to the CPU, as OBS does.
- **Vertical-only mode**: hide the main canvas and keep just the vertical one when you only stream vertically; the main picture isn't composited while nothing uses it.
- **A monitoring button on every mixer channel**, like OBS: one click to hear a channel through your monitoring device, one click to stop.
- **Ferrous Link by computer name**: type the sending PC's Windows computer name (or the Link's name, in any case) instead of its IP address; the list of senders shows which PC each one is on, with a firewall hint when nothing appears.
- **Ctrl+Shift+F12 saves a screenshot** of the Ferrous Studio window as a full-resolution PNG (in `%APPDATA%\Ferrous Studio\screenshots`), handy for bug reports.
- **Encoder preset for Hardware Links** (Settings → Ferrous Link): P1 (fastest) to P7 (best quality), P6 by default: cleaner detail at the same bitrate, on the GPU's own video engine so games keep their frame rate.

## Better in 1.0

- **Cleaner docking**: tab bars appear only where a dock holds more than one tab; single docks get a small corner title that stays readable on every theme. Docks still snap together exactly as before.
- **Performance Monitor and Stats** scale to any dock size: steady graph cards, summary rows that don't jump, multi-column stats in wide docks, no wasted space.
- **Controls** fit narrow docks without scrolling; the settings cog and Recordings button always stay visible.
- **Hardware Links**: a keyframe every 2 seconds instead of every second (fewer quality pulses).

## Fixed in 1.0

- **Changing a Hardware (NVENC) Link setting froze Ferrous until Windows closed it**: the old Link and its GPU encoder waited on each other. A restart now takes about a tenth of a second.
- **Saved replays hitched every 2 seconds**: the replay segments were joined with a gap of 2–4 frames at each join. Replays are now continuous in picture and sound.
- **"The system cannot find the path specified (os error 3)" on a Hardware Link receiver**: a saved FFmpeg path that no longer exists now falls back to the bundled FFmpeg, and a decoder that can't start says which path it tried.
- **The darker GPU preview** and a stale preview after a scene switch.
- **Add Source menu text overlapping**, and the Window Capture icon missing from it.
- **A "frame size mismatch" error** logged when the vertical replay buffer started (harmless, now silent).
- The preview reopens by itself if its dock is closed.

## Removed in 1.0 (simpler, nothing lost)

- **HDR10 output**: SDR sources mapped to HDR gave nothing over SDR. HDR *capture* (tone-mapping an HDR display to SDR) stays.
- **The GPU capture, pipelined read-back and adaptive-JPEG switches**: GPU capture and pipelined read-back are now always on where they work and fall back by themselves; the JPEG Link keeps a fixed quality.
- **Snap guides and the dock compass**, which duplicated the live snap preview.

## Requirements and status

- Windows 10 1809 or later, 64-bit. Windows 11 is needed for the virtual camera.
- The installer includes FFmpeg (GPL build with x264, x265, SVT-AV1, AOM, NVENC, QSV and AMF), the virtual camera source, the OBS plugin host and the example plugin.
- Tested daily on a two-PC setup (gaming PC with an RTX 4070 Ti SUPER sending over Ferrous Link to a streaming PC with an RTX 2070 SUPER): GPU compositing, game capture, zero-copy NVENC recording, the replay buffer, the vertical canvas and Ferrous Link are tested there.
- Not yet run on real hardware in this build environment: VST3 editors, the D3D12/Vulkan Video encoders and AMD/Intel zero-copy encoding. Those paths compile for Windows and fall back safely.

## Screenshots

| | |
|---|---|
| ![Main window](https://raw.githubusercontent.com/KelboLive/FerrousStudio/main/docs/screenshots/01-main-window.png) | ![Themes](https://raw.githubusercontent.com/KelboLive/FerrousStudio/main/docs/screenshots/02-settings-general-themes.png) |
| ![Link preset](https://raw.githubusercontent.com/KelboLive/FerrousStudio/main/docs/screenshots/03-ferrous-link-hardware-preset.png) | ![Video settings](https://raw.githubusercontent.com/KelboLive/FerrousStudio/main/docs/screenshots/04-settings-video.png) |
| ![Add Source](https://raw.githubusercontent.com/KelboLive/FerrousStudio/main/docs/screenshots/05-add-source.png) | ![View menu](https://raw.githubusercontent.com/KelboLive/FerrousStudio/main/docs/screenshots/06-view-menu-docks.png) |

Full history: [CHANGELOG.md](https://github.com/KelboLive/FerrousStudio/blob/main/CHANGELOG.md)

Ferrous Studio is licensed under GPL-2.0-or-later. The bundled FFmpeg GPL build is GPL-licensed.
