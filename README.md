<p align="center">
  <img src="docs/icon.png" width="128" alt="Ferrous Studio icon">
</p>

# Ferrous Studio

![Ferrous Studio](docs/screenshot.png)

**[Download Ferrous Studio 1.1.6 for Windows](https://github.com/KelboLive/FerrousStudio/releases/latest)**: one installer with everything included (FFmpeg, virtual camera, OBS plugin host).

**A lean, fast recording and streaming studio for Windows, written in Rust: a modern successor to OBS Studio.**

The practical guide — first run, sources, audio, recording, streaming, the vertical canvas, two-PC
Ferrous Link, Soundboard and TikTok — is in [`docs/GUIDE.md`](docs/GUIDE.md).

## The goal

OBS is the standard, but it spends more CPU, GPU and memory than it needs to, and it makes you hunt
through plugins for things people use every day. Ferrous Studio has one aim: **capture, composite, encode,
record and stream with as little overhead as possible, and still give you the cleanest, smoothest picture
your hardware can produce.** In practice that means:

- **Low resource use first.** A GPU compositor (filters included) with a CPU fallback; on NVIDIA, encoding
  inside Ferrous Studio straight from the GPU (as OBS does), with FFmpeg only writing the file or sending the stream;
  only the read-back each frame actually needs; GPU capture; a preview drawn straight from the GPU; HDR tone-mapping on the GPU; memoised static
  scenes; a capped window redraw rate; and no work done for windows or previews you aren't looking at.
  Every feature is judged against its cost.
- **Picture quality you can measure.** Every encoder is tuned (two-pass, lookahead, adaptive
  quantisation, 10-bit internals), and a built-in benchmark compares
  settings by speed *and* quality (SSIM/VMAF) so you pick settings from evidence, not guesses.
- **The things OBS needs plugins for, built in.** Source clone, undo/redo, track-matte transitions, vertical
  canvas for TikTok/Shorts, Ferrous Link (a LAN video/audio link between PCs), virtual camera, VST3, and
  safe game capture that never injects into a game.
- **Familiar, not foreign.** obs-websocket 5 compatible (Stream Deck, Touch Portal and Streamer.bot work),
  OBS scene-collection import, and an OBS-style Add Source dialog.

> **Status: 1.1.6.** Used daily on a two-PC setup (gaming PC with an RTX 4070 Ti SUPER sending over Ferrous Link to
> a streaming PC with an RTX 2070 SUPER): GPU compositing, game capture, zero-copy NVENC recording, the replay
> buffer, the vertical canvas and Ferrous Link are tested there. Not yet run on real hardware: VST3 editors,
> the D3D12/Vulkan Video encoders and AMD/Intel zero-copy encoding. Details and test evidence: [`docs/archive/PROGRESS.md`](docs/archive/PROGRESS.md).
## What's new in 1.1.6

1.1.6 is the result of a whole-app audit - eighteen scopes, every finding measured before it was
changed. The numbers below are the before/after from that work, not estimates.

- **Idle costs nothing.** A still scene with the preview open measured **0 % GPU over a 6-hour run**
  (8-10 % before). Composition follows what actually changed: an unchanged capture, an unconsumed
  vertical canvas and a still preview no longer compose. Moving the pointer over the window no longer
  pins the redraw rate at 60 fps either.
- **Switching output mode no longer rebuilds the GPU device.** Landscape / Both / Vertical used to
  create a whole D3D12 device per switch - 103 ms of driver work and a ~60 % GPU spike for seconds.
  Both canvases now share one device: **3.4 ms per switch, zero devices created**.
- **A 4K canvas feeding a 1080p stream composes at 1080p.** The in-process encoder copies the canvas,
  it never needed the canvas at 4K: **174 -> 80 MB of VRAM and 31.6 -> 7.9 MB copied per frame**.
- **An idle Link gives its memory back.** An undrawn Link releases **218 MB at 1080p** (190 MB of
  pictures, 25 MB of decode scratch, record bodies) and resumes in one frame; a paused lossless link
  resumes exact.
- **Undo stops copying the world.** 100 steps at 500 items went from **50.8 MB to 0.48 MB**, with the
  same behaviour and a byte cap as a backstop.
- **The audio callback is lock-free and allocation-free.** It used to take a mutex the UI also held
  and could allocate 384 kB inside a real-time deadline; the mix thread now allocates nothing per
  tick, and a leaked thread handle per audio start is gone.
- **Faster start.** The GPU instance asks for DX12 only (Vulkan was being enumerated first) and the
  FFmpeg probes run after the first frame instead of on the way to it.
- **Honest numbers.** The VRAM gauge now counts the source textures it used to ignore - up to 253 MB
  with large sources - and the pipeline budget gates VRAM instead of only printing it. Two-pool caps
  and an adaptive ring keep the worst case bounded.

The engineering record - every finding, its measurement, and what was deliberately not changed - is in
[`docs/archive/AUDIT-SUMMARY.md`](docs/archive/AUDIT-SUMMARY.md).

## Highlights

| | |
|---|---|
| **Filters on the GPU** | Chroma key, colour correction, scroll, LUTs and the background-removal mask run as GPU passes in the compositor (shaders compile the first time you use a filter). CPU twins stay as the fallback and are tested to give the same picture. |
| **Zero-copy NVIDIA encoding** | Recording, streaming, the replay buffer and Hardware Links of the program picture encode with NVENC inside Ferrous Studio, straight from the canvas texture on the GPU: no picture copied to system memory, no raw frames through a pipe. FFmpeg only muxes and sends. Your rate control, preset, keyframes and B-frames carry over. Settings → Video → *Zero-copy encoding* (on); anything else falls back to the FFmpeg path by itself. |
| **Only the read-back each frame needs** | The GPU path copies the picture back to the CPU only in the form something will use that frame: NV12 for encoders that take it, JPEG's YCbCr for the JPEG Link, nothing for GPU-encoded outputs, and full BGRA only when the preview is due, a transition runs or the virtual camera is on. |
| **Preview straight from the GPU** | With *GPU preview* on, the compositor and the window share one GPU device and the preview is drawn from the canvas texture: nothing comes back to the CPU. Otherwise the GPU draws it at window size and reads back only that. Minimise Ferrous Studio and it costs nothing. |
| **GPU capture** | Display, window and game capture hand each frame to the GPU compositor as a shared texture (synchronised with a shared GPU fence), skipping the copy through system memory, and fall back to the normal path by themselves when something needs the CPU copy. |
| **Display Capture (DXGI)** | A second display-capture path with a raw `IDXGIOutputDuplication` backend: it composes the cursor itself (colour, legacy and monochrome), tone-maps each HDR monitor and releases every frame immediately. Full-screen 60 fps content on a 2560×1440 240 Hz HDR display measured 60 frames/s, a 17.4 ms worst gap and 9.1% 3D, with no Copy, Encode or Decode work. It keeps the display awake (`ES_DISPLAY_REQUIRED`) and captures at most 60 fps; WGC stays the default and fallback for new scenes. |
| **HDR displays** | On a display in HDR, captures are taken in 16-bit and tone-mapped on the GPU, with Windows' SDR content brightness as white: highlights roll off instead of clipping to flat white. |
| **Sharper downscaling** | Layers shrunk by more than about 1.25:1 (a 4K display on a 1080p canvas) are area-averaged, so fine lines and text stop shimmering. 1:1 and enlarged layers cost nothing extra. |
| **A GPU figure you can trust** | The Performance Monitor reads the card's own utilisation (the same counter RTSS shows) instead of Windows' per-engine counters, which can read far too high. |
| **Window frame rate** | Settings → General: cap Ferrous Studio's own window at 30/60/120/144/240 fps or unlimited, so it doesn't compete with your game for the GPU. Your video's frame rate is unaffected. |
| **Three complete interface styles** | **Graphite**, **Studio Glass** and **Broadcast** replace the old ten themes. Each draws the whole shell: visible dock tab bars, glass film and lavender hairlines on Studio Glass, tinted top and status bars, a rounded preview with PROGRAM/fps badges, the concept's controls order and vertical mixer strips with M/S tags and a dB scale. Saved theme ids migrate to the closest style. |
| **Smooth replays and a hardware Link that holds a still picture** | Saved replays are joined seamlessly (no hitch at segment joins). Hardware Links pick NVENC P1–P7 and hold an unchanged picture instead of re-encoding it, so a static scene costs almost no GPU; the **Gaming** preset sets P5 and 40 Mbps in one click. |
| **Ryzen X3D CPU placement** | Settings → Video → Advanced rendering → **CPU placement (X3D)**: **Auto** confines Ferrous and its child processes to the frequency CCD while a fullscreen game is focused, leaving the cache CCD to the game, then restores all cores; **Always** keeps them there; **Off** leaves affinity alone. The split is detected from the L3 cache groups. |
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
| **CPU placement (X3D)** | On a Ryzen X3D with two L3 cache groups, **Settings → Video → Advanced rendering → CPU placement (X3D)** keeps Ferrous and its child processes on the frequency CCD while a fullscreen game is focused (**Auto**), always (**Always**), or leaves affinity alone (**Off**); the split is detected from the L3 cache topology, not a model list |
| **Vertical canvas** | Second 9:16 canvas with its own per-scene layout, for TikTok, Shorts and Reels, alongside the main canvas |
| **Sources** | Display (WGC, or **DXGI**), window, **game capture** (follows your game, no injection) and **application audio** capture; webcams and capture cards; media files and URLs; images; colour; **text** (from file too); **browser** (headless Edge, transparent); **Ferrous Link**; plugin sources; **OBS plugin sources** (run on your OBS install's libobs); test pattern |
| **Filters** | Chroma key, colour correction, scroll, LUT; RNNoise noise suppression, gate, compressor, limiter, gain; **VST3 effects** (generic editor, plus the plugin's own editor window); plugin filters |
| **Audio** | WASAPI desktop and mic plus per-source channels, 6 tracks, monitoring; **OBS-style vertical mixer strips** (stereo peak/RMS meters, M/S tags, dB scale, peak hold and clip lights, gliding faders; horizontal or vertical layout); fresh profiles open with the vertical strips; volume and mute saved per source; **Soundboard** with hotkeys, ducking and starter sounds; **GoXLR / GoXLR Mini** channels |
| **Encoders** | NVENC, AMF, Quick Sync (H.264/HEVC/AV1), **DirectX 12 Video and Vulkan Video** (H.264/HEVC/AV1 on any GPU whose driver supports them), Media Foundation, x264, x265, SVT-AV1, AOM. Every encoder is test-encoded before it's offered. The canvas can be converted to the encoder's YUV format in Ferrous Studio, multi-threaded, before it reaches FFmpeg (62% less data per frame) |
| **Outputs** | Recording (MKV, MP4, fragmented MP4, MOV, TS, FLV; multitrack; separate recording resolution), streaming (RTMP/RTMPS, SRT, WHIP) with auto-reconnect, **multistream destinations**, **replay buffer** (plus a vertical clip), **virtual camera** (Windows 11) |
| **TikTok** | TikTok LIVE dock and chat (sign in, create the room with title/category, hand its server/key to the stream, watch chat/gifts/follows), per-session key prompt, vertical canvas output, vertical replay clips; a room ends durably (kept until Streamlabs confirms, with retries and recovery on the next launch), a room still being created can be cancelled, an expired sign-in asks you to sign in again, and chat disconnects when the room ends |
| **Ferrous Link** | obs-teleport successor: LAN discovery on every network adapter; JPEG made the obs-teleport way (the GPU converts to YCbCr, the Link compresses the planes on CPU workers, on the frequency CCD on a Ryzen X3D, optional full colour detail), lossless+alpha, or a hardware codec (NVENC inside Ferrous Studio from the GPU, evenly paced on the receiver); the hardware codec holds an unchanged picture instead of re-encoding it, with NVENC P1–P7 and a **Gaming** preset (P5, 40 Mbps); pushes are driven by frame count, so a slow tick cannot skip a 16.7 ms send slot and open a 33 ms gap; find the sender by computer name, **PIN with SPAKE2 encryption** (protocol v4; install the same build on both PCs), a port that stays put across setting changes, live stats |
| **Control** | **Undo/redo** (Ctrl+Z), per-scene transitions, program projector and multiview windows, Global hotkeys, **obs-websocket 5 compatible** API (Stream Deck, Touch Portal, Streamer.bot, TikFinity) |
| **Extensibility** | Native C-ABI plugin system (`docs/PLUGINS.md`); **OBS plugin bridge** for OBS plugin sources (`docs/OBS_PLUGIN_BRIDGE.md`); VST3 |
| **Presets** | **Recording presets** (built-in and your own) and a **speed/quality benchmark** that ranks settings for your PC |
| **Setup** | First-run **benchmark** (encoders, compositor, upload, ingest-server ranking) with separate streaming and recording recommendations; quick auto-config wizard |
| **Uninstall** | The uninstaller offers to remove settings, scenes, profiles, sounds, WebView2 data, caches, logs, leftovers from older Ferrous/Ember versions and temp scratch; recordings in your Videos folder are never removed. Silent uninstall keeps data unless `/CLEAN=1` is passed |
| **Organisation** | Profiles, scene collections, **OBS scene-collection import** |
| **Ease of use** | **Simple mode** by default (switch to Advanced any time), a calmer Advanced layout (one **Project** menu, Record/Stream first, power settings under **More**), **Focus mode**, empty-state tiles and scene templates, a **pre-flight check** before recording or going live, plain-language errors with fix buttons, Undo toasts, a **Ctrl+K command palette**, a first-run tour and troubleshooting page, **Save diagnostics**, an **update check**, and a [user guide](docs/GUIDE.md); accessibility: interface zoom, high-contrast colours within a style, colour-blind meters, reduce motion, visible keyboard focus, keyboard source navigation and AccessKit names |
| **UI** | **Graphite, Studio Glass and Broadcast** interface styles (old theme ids migrate automatically; Studio Glass has Solid, Frosted and Full glass), visible dock tab bars, glass film and hairlines, tinted top and status bars, a rounded preview with PROGRAM/fps badges and vertical mixer strips. Fully modular docks: every card (preview, scenes, sources, mixer, controls, properties, stats, performance, vertical canvas) can be dragged and snapped beside, above, below or into any other dock with a live snap preview, resized, floated, closed and reopened; layout presets, named saved layouts and a layout lock; **custom browser docks** (chat, alerts, activity feeds as live pages, like OBS); **Stats** dock (choose your stats); **Performance Monitor** (per-source CPU/GPU with graphs); layout remembered between sessions |

## Screenshots

Taken from the 1.0 build on the streaming PC (RTX 2070 SUPER), receiving Call of Duty from the gaming PC over
Ferrous Link, with the vertical canvas laid out for TikTok.

| | |
|---|---|
| ![Main window](docs/screenshots/01-main-window.png) **Advanced mode**: preview, sources, Performance Monitor, mixer with monitoring buttons, Stats, Controls and the vertical canvas | ![Interface styles](docs/screenshots/02-settings-general-themes.png) **Settings → General**: interface styles, panel style, window frame rate and accessibility |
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

## Building

### Install

Download `FerrousStudio-<version>-Setup.exe` from [Releases](https://github.com/KelboLive/FerrousStudio/releases)
and run it. It includes FFmpeg, the virtual camera, the OBS plugin host and the example plugin, installs
WebView2 if Windows lacks it, and can add a Windows Firewall rule for Ferrous Link. A portable zip is there too.
Uninstalling offers to remove settings, scenes, profiles, sounds, WebView2 data, caches, logs and older
Ferrous/Ember data; recordings are never removed, and a silent uninstall keeps data unless `/CLEAN=1` is passed.

### Option A: GitHub Actions (no local setup)

Every push to `ui/modern-shell` runs the tests and builds the app with FFmpeg and the installer
(`.github/workflows/windows.yml`). To get a test build, sign in to GitHub, open **Actions > Windows build**,
pick the newest green run and download `FerrousStudio-windows-x64` at the bottom of the page. The zip holds
the installer and the portable version; test builds are kept for 7 days. Pushing a `v*` tag publishes them
as a GitHub release.

### Option B: locally on Windows 10 (1903+) or 11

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

The previous to-do list is done (see "README to-do list" in `docs/archive/PROGRESS.md`). What remains:

- **Run the Windows-only parts on real hardware.** The virtual camera source, VST3 editor windows,
  the D3D12/Vulkan encoders and the OBS host on `obs.dll` all compile for Windows, but haven't run
  on a Windows machine yet.
- **Measure against OBS on real hardware** (same game, same Link or recording) and close what remains.
  The preview is now drawn at window size on the GPU and only that small copy is read back; drawing it
  straight from the compositor's texture (one GPU device for compositor and window, as OBS does) would
  remove the last copy.
- **Zero-copy encoding for AMD (AMF) and Intel (Quick Sync)**, the same way as NVENC; those cards use the
  FFmpeg path until then.
- **OBS plugin filters** through the bridge (sources work today).

## License

GPL-3.0-or-later (Ferrous Studio was GPL-2.0-or-later before 1.0's TikTok LIVE dock, which is derived from
the GPL-3.0 [StreamLabsTikTokStreamKeyGenerator](https://github.com/Loukious/StreamLabsTikTokStreamKeyGenerator)).
This project contains no OBS code. The bundled FFmpeg GPL build is GPL-licensed.
