# Changelog

Newest first. Each entry lists what changed for users; the detail and test evidence live in
[`docs/PROGRESS.md`](docs/PROGRESS.md).

## Unreleased

### Build and release
- `tools/release.py` now rewrites the winget installer manifest's own `PackageVersion` too; a copy
  of the previous version's directory used to keep the old number until validation caught it.
  Unit tests for the manifest rewriting run in CI.
- A weekly cargo-fuzz job exercises the Link framing, `Hello`, discovery, AEAD, codec-header and
  PAKE parsers on nightly Rust.
- The headless-browser test gets the whole CI runner and a 120 s first-paint budget; it missed a
  90 s deadline once while sharing a two-core runner with the encoding tests.

### Documentation
- New [`docs/GUIDE.md`](docs/GUIDE.md): first run, sources, audio, recording, streaming, the vertical
  canvas, two-PC Ferrous Link and troubleshooting. **Help → User guide** opens it.

### Performance
- An idle **Ferrous Link** no longer keeps the compositor running. A Program Link with no connected
  receiver does not composite the canvas, and a zero-copy Hardware Link's GPU encoder is fed only
  while an output or a Link receiver is active. With every preview hidden, the idle cost is
  capture-only instead of a full 60 fps composite and encode.

## v1.0.3

### Security
- **Ferrous Link**: a receiver with a pairing PIN now refuses an unencrypted sender; handshake
  messages are capped at 64 KB; a failed OS random generator now stops the link instead of reusing a
  key; and one source IP is limited to 12 handshake attempts per 10 seconds. Random malformed
  handshake, frame and discovery bytes are covered by non-panicking tests. The receiver also stops cleanly when the Link is removed or the app closes (a
  blocked read could previously keep it alive).
- **Ferrous Link protocol v4**: the PIN handshake is now **SPAKE2** (the ristretto255 suite of
  `pakery-spake2`). It removes the offline PIN-guessing weakness and gives forward secrecy. Both PCs
  must run the same build; a 1.0.2 peer gets the existing "different version" message.
- The Pairing PIN field warns about short PINs and can generate a random 12-character one.
- New [`docs/LINK_THREAT_MODEL.md`](docs/LINK_THREAT_MODEL.md) and
  [`docs/LINK_PROTOCOL_V4.md`](docs/LINK_PROTOCOL_V4.md).

### Added
- **Save diagnostics**: Help → Save diagnostics writes a zip with the log, settings (passwords,
  stream keys and PINs removed), monitors, encoder results and recent crash reports, ready to
  attach to a bug report.
- **Focus mode** (View → Focus mode: preview + controls) closes every other panel so the picture and
  the record/stream buttons have the window; reopen panels from the same menu.

### Changed
- **A calmer Advanced layout**: the top bar has one **Project** menu for profiles and scene
  collections instead of two, and the **Edit** menu is gone (Transform lives in a source's
  right-click menu; Settings is in File, the ⚙ button and **Ctrl+,**).
- **Controls** shows Record and Stream first, then Settings/Recordings; replay, the virtual camera
  and Studio Mode sit in a collapsed **More** row that opens by itself while one of them is running.
- **Settings** shows the five everyday tabs; Hotkeys, Ferrous Link and Advanced are under **More**.
  The search box still finds every setting.
- **Scenes and Sources** use words for Add, Remove and Rename instead of lone symbols; the move and
  undo buttons keep their tooltips and are grouped separately.
- **Settings → Video** keeps the canvas, output size, frame rate, vertical canvas and compositor on
  screen; GPU priority, zero-copy encoding and GPU preview are under **Advanced rendering**.
  **Recording → Replay buffer** is collapsed too. Both open themselves when one of their options is
  changed from the default.
- **Source rows** show the eye always, and the lock and vertical-canvas toggles only on the selected
  or hovered row (or when they are switched off), so a long source list is easier to scan. All three
  remain in the right-click menu.

### Accessibility
- **Keyboard focus is visible**: focused buttons, checkboxes and drop-downs get an accent ring from
  the theme's active style (thicker in high-contrast mode), and the hand-painted Record/Stream
  buttons, source rows, Add Source tiles, theme cards and mixer faders draw the same ring
  themselves. Tab and Shift+Tab move through them.
- **Source rows** open Properties with Enter, toggle visibility with Space, and move with the arrow
  keys; a focused mixer fader changes by 0.5 dB per arrow press (Home returns to 0 dB).
- Screen readers get a name, role and selected state for source rows, Add Source tiles, theme
  cards and faders through AccessKit.
- **Settings** focuses its search box when it opens, Enter jumps to the first match, and Esc closes
  without applying (the footer says so).

### Build and release
- The Link end-to-end tests run one at a time in CI; the suite went from about 11 minutes (one test
  took 8) to under a minute.
- `tools/release.py winget-pr` opens the winget-pkgs pull request from the prepared manifest. It
  checks the exact head branch through the API, so it never resets a branch that has a PR.
- GitHub issue forms for bug reports (asking for the diagnostics zip) and feature requests.

### Performance
- **Ferrous Link** no longer copies the received payload a second time before decoding (a 4K
  lossless frame is tens of megabytes), and avoids pointless queue work when its one-slot encoder
  queue is full. Discovery and receiver bookkeeping are capped or pruned.
- The **Performance Monitor** forgets sources that have been removed instead of keeping their
  histories and smoothing values for the rest of the session.
- An uncapped **preview is limited to 30 fps while recording or streaming** by default, halving the
  preview readback without touching the recorded or streamed picture. It can be turned off under
  View → Preview.
- Added [`docs/PERFORMANCE.md`](docs/PERFORMANCE.md) with the measured costs, the remaining
  candidates and the profiling procedure.

## v1.0.2

### Added
- **Update check**: at startup Ferrous Studio asks GitHub for the latest release and shows a small
  notice with a **Get X.Y.Z** button when a newer version exists. Turn it off with *Check for
  updates at startup* in Settings → General; *Help → Check for updates* always runs it on demand.

### Fixed
- **Reinstalling no longer piles up firewall rules**: the installer replaces its Ferrous Link rule
  instead of adding another copy on every upgrade.

### Build and release
- `cargo deny check advisories` runs every Monday, so new RustSec advisories are noticed between
  pushes.
- `tools/release.py` prepares a version bump, fills the winget manifests from a published release's
  checksums, and creates and pushes the release tag.

## v1.0.1

### Fixed
- **Free disk space in the Performance Monitor**: on Windows the watched path resolved to a
  `\\?\C:\...` verbatim form that never matched a drive, so the figure was always missing.
- **Discovery with several instances**: the Link discovery listener is now shared by every process
  on the PC (SO_REUSEADDR + loopback multicast), so a second instance no longer loses the sender
  list; connecting to an explicit address no longer starts the listener at all.

### Build and release
- CI pins Rust, FFmpeg and every GitHub Action; FFmpeg is cached and checksum-verified, and each
  release publishes `SHA256SUMS` and build provenance.
- The pipeline runs `actionlint`, a Markdown link check, `cargo fmt --check`, `clippy -D warnings`,
  `cargo deny`, `cargo doc -D warnings` and nextest (one process per test); the workspace is
  formatted with rustfmt.
- The dependency set is current (sysinfo 0.40, sha2 0.11, base64 0.23, wry 0.58, parking_lot 0.13,
  …); `windows-core` stays on 0.62 to match the `windows` crate.

## v1.0.0 - Ferrous Studio

The first release under the new name, with an installer. Highlights since v0.4:

### New
- **Renamed to Ferrous Studio.** Settings, profiles, scenes and plugins are copied from `%APPDATA%\Ferrous` to `%APPDATA%\Ferrous Studio` on first launch (the old folder is left as it was). The virtual camera is now "Ferrous Studio Virtual Camera".
- **Windows installer** with everything included: FFmpeg (GPL build with every encoder), the virtual camera, the OBS plugin host, the example plugin, the C runtime built into the exe, WebView2 installed where it's missing, and an optional Windows Firewall rule for Ferrous Link. A portable zip is published alongside it.
- **Preview straight from the GPU** (Settings → Video → *GPU preview*): the compositor and the window share one GPU device, so the preview is drawn from the canvas texture with no copy back to the CPU, as OBS does.
- **Vertical-only mode**: hide the main canvas and keep just the vertical one when you only stream vertically; the main picture isn't composited while nothing uses it.
- **A monitoring button on every mixer channel**, like OBS: one click to hear a channel through your monitoring device, one click to stop.
- **Ferrous Link by computer name**: type the sending PC's Windows computer name (or the Link's name, in any case) instead of its IP address; the list of senders shows which PC each one is on, with a firewall hint when nothing appears.
- **Ctrl+Shift+F12 saves a screenshot** of the Ferrous Studio window as a full-resolution PNG (in `%APPDATA%\Ferrous Studio\screenshots`), handy for bug reports.
- **Encoder preset for Hardware Links** (Settings → Ferrous Link): P1 (fastest) to P7 (best quality), P6 by default: cleaner detail at the same bitrate, on the GPU's own video engine so games keep their frame rate.

### Better
- **Cleaner docking**: tab bars appear only where a dock holds more than one tab; single docks get a small corner title that stays readable on every theme. Docks still snap together exactly as before.
- **Performance Monitor and Stats** scale to any dock size: steady graph cards, summary rows that don't jump, multi-column stats in wide docks, no wasted space.
- **Controls** fit narrow docks without scrolling; the settings cog and Recordings button always stay visible.
- **Hardware Links**: a keyframe every 2 seconds instead of every second (fewer quality pulses).

### Fixed
- **Changing a Hardware (NVENC) Link setting froze Ferrous until Windows closed it**: the old Link and its GPU encoder waited on each other. A restart now takes about a tenth of a second.
- **Saved replays hitched every 2 seconds**: the replay segments were joined with a gap of 2–4 frames at each join. Replays are now continuous in picture and sound.
- **"The system cannot find the path specified (os error 3)" on a Hardware Link receiver**: a saved FFmpeg path that no longer exists now falls back to the bundled FFmpeg, and a decoder that can't start says which path it tried.
- **The darker GPU preview** and a stale preview after a scene switch.
- **Add Source menu text overlapping**, and the Window Capture icon missing from it.
- **A "frame size mismatch" error** logged when the vertical replay buffer started (harmless, now silent).
- The preview reopens by itself if its dock is closed.

### Removed (simpler, nothing lost)
- **HDR10 output**: SDR sources mapped to HDR gave nothing over SDR. HDR *capture* (tone-mapping an HDR display to SDR) stays.
- **The GPU capture, pipelined read-back and adaptive-JPEG switches**: GPU capture and pipelined read-back are now always on where they work and fall back by themselves; the JPEG Link keeps a fixed quality.
- **Snap guides and the dock compass**, which duplicated the live snap preview.

## v0.4
- **Start never freezes the window**: Start Recording, Start Streaming, Go Live and the replay buffer start in the background (FFmpeg and the GPU encoder can take a few seconds), with "Starting…" on the button until they are up.
- **Sources start off the render thread**: capture, media, devices, browser, images, plugins and Link receivers start on a helper thread and appear when ready, so a slow driver, a hung window or a big file can't hold up rendering (and every recording, stream and Link with it).
- **Reconnects off the render thread, and zero-copy again**: a dropped stream reconnects on a helper thread without holding up rendering, and the reconnected stream uses zero-copy GPU encoding again (it used to fall back to FFmpeg encoding).
- **Hardware Links at start-up** get their GPU encoder (they were made before the render thread existed, waited 3 s and fell back to FFmpeg).
- **CI**: a muxer test passed Windows paths through FFmpeg's tee list, where `:` and `\` mean something else; it now uses plain names.
- **Lighter preview**: the GPU draws the preview at the window's size, in the window's colour order, and only that small copy comes back to the CPU (about 3.7 MB a frame at 1440p instead of 14.7 MB, with no CPU scaling). Recordings, streams and Links are unaffected.
- **Game Capture can't stall rendering any more**: looking for the game ran on the render thread and reads window titles, which waits on each window; a game still loading (or hung) froze rendering for many seconds, so a recording started before the game failed with "FFmpeg audio input never opened". The search and the capture start now run on their own thread.
- **One graphics API fewer**: the Ferrous window draws with DirectX 12 like the compositor (Vulkan was eframe's default), falling back to Vulkan by itself; `WGPU_BACKEND` still overrides.
- **Capture hands frames over without waiting**: the capture signals a shared fence after each GPU copy and the compositor's GPU waits on it, instead of the capture thread polling for the copy to finish. Devices without shared fences keep the old wait.
- **Quieter log**: the game-search and UI-rate lines appear every 5 minutes instead of every 15–30 seconds (and losing the game is logged at once).
- **CI fixed**: the Windows build's only failing test assumed the system monitor sampled within 4 s, but on Windows it waits 5 s after start on purpose; the test now waits for the sample.
- **Video filters on the GPU**: chroma key, colour correction, scroll, LUTs and the background-removal mask now run as GPU passes in the compositor instead of per-pixel CPU loops, with CPU twins kept as the fallback (tests prove both give the same picture).
- **GPU-resident capture (experimental, off by default; Settings → Video → GPU capture)**: Windows display, window and game capture can hand each frame to the GPU renderer as a shared texture, skipping the copy to system memory. It falls back to the normal CPU copy by itself for plugin filters, background removal, nested scenes, a different GPU, or any error.
- **Sharper downscaling**: layers shrunk more than ~1.25:1 (a 4K display capture on a 1080p canvas, a big camera in a corner) are now area-averaged instead of bilinear-sampled, on both the GPU and CPU compositors, so fine lines and text no longer shimmer or vanish. 1:1 and enlarged layers are unchanged and cost nothing extra.
- **A GPU figure you can rely on**: the Performance Monitor's system GPU percentage now comes from the card's own utilisation counter (the one RTSS and the NVIDIA overlay read), with the Windows counters as a fallback. Windows' per-engine counters can read far too high, and they no longer drive the headline figure. CPU totals say whether they are "of all cores" or "of one core".
- **Window frame rate** (Settings → General): Ferrous's own window redraws at most 30, 60 (default), 120, 144 or 240 times a second, or unlimited. It never changes your video's frame rate; lower values use less GPU.
- **Startup stability**: the GPU compositor only considers Vulkan and DirectX 12 (the OpenGL probe could crash on some PCs), GPU filter shaders compile the first time a filter is used, and a native crash writes `native-crash.txt` (exception code and module) next to your settings.
- **NVIDIA encoding inside Ferrous, straight from the GPU (as OBS does)**: recording, streaming, the replay buffer and Hardware Links of the program picture encode with NVENC in-process from the canvas texture; FFmpeg only writes the file or sends the stream. B-frames, your rate control and preset carry over; frames reach FFmpeg in MPEG-TS/IVF with exact timestamps (a bare stream starved recent FFmpeg's audio input). Settings → Video → *Zero-copy encoding* (on); anything else, or any failure starting it, uses the FFmpeg path.
- **Only the read-back a frame needs**: the GPU path no longer copies the full BGRA picture back every frame. Outputs that take the GPU's NV12 get only that, GPU-encoded outputs get nothing, and BGRA comes back only when the preview is due, a transition runs or something else on the CPU looks at the picture.
- **JPEG Link the obs-teleport way**: the GPU converts the program picture to JPEG's YCbCr (BT.601 full range) and the Link compresses those planes directly: 1.5 bytes a pixel read back instead of 4, and no colour conversion on the CPU.
- **HDR displays**: captures are taken in 16-bit and tone-mapped on the GPU to standard range, with Windows' SDR content brightness as white, so highlights roll off instead of clipping to flat white.
- **GPU capture really on**: captures follow the setting live (game capture used to start before it was applied and stayed on the CPU path), and the log says when it is in use.
- **Fixes**: a recording with a static scene no longer waits forever for its first frame; audio from the seconds FFmpeg takes to open its inputs is kept, so sound starts with the picture; a window saved at a tiny size (minimised, remote desktop) reopens at a normal size.
- **Ferrous Link, tested gaming PC to streaming PC**: JPEG now works like obs-teleport (quarter-resolution colour, every core but one, short bursts queue instead of dropping), with a *Full colour detail* option for sharper HUD text; the Hardware codec no longer bursts frames (no lookahead, frames released as encoded, "hq" tuning) and the receiver paces them evenly; a link keeps its port when its settings change.
- **GPU priority on by default**, as in OBS: with a game using the whole GPU, this is what keeps Ferrous at its frame rate.
- **Game Capture finds anti-cheat and Game Pass games** (Call of Duty and similar didn't appear at all), tolerates borderless windows a few pixels short of the monitor, and logs why when it can't find a game.
- **Vertical canvas** reads back a frame late like the main canvas, instead of stalling every changed frame.
- **Works with newer FFmpeg builds**: recent FFmpeg refuses `-thread_queue_size` in front of an input, which stopped the replay buffer (and would stop recording and streaming) with "Error opening input files: Invalid argument". Ferrous now tests your FFmpeg once and leaves the option out when it isn't accepted.
- **Efficiency and robustness pass**: one persistent GPU buffer for layer parameters instead of a new buffer per layer per frame; the capture thread sleeps instead of spinning while the GPU finishes a copy; audio buffers are sized up front; event, remote-control and client queues are bounded so a stalled reader can't grow memory; a frame of the wrong size is skipped instead of panicking; a poisoned lock no longer stops transitions.
- **Security and robustness pass**: the remote-control server no longer lets a client skip the password with Reidentify; Ferrous Link survives malformed or hostile senders (empty/short messages, absurd picture sizes), encrypts each connection under its own key, and no longer lets a silent peer block new receivers; Stop no longer hangs when FFmpeg stops reading (it is killed after 15 s).
- **Debug pass**: damaged settings, scene and library files are repaired or kept as `.bad` instead of failing; 14 corrupt-profile launches (truncated, empty, binary, zero/huge fps, bad UI scale or layout) start cleanly; Settings tabs and the scene/source button rows now wrap in narrow windows so nothing is unreachable.
- **Recording presets and a speed/quality benchmark** (Settings → Recording).
- **HDR10 output** for HEVC and AV1 (SDR sources mapped to BT.2020/PQ, adjustable white level).
- **Encoder quality pass**: NVENC two-pass and lookahead, H.264 High profile, AV1 10-bit internals, Quick Sync
  adaptive I/B, AMF VBAQ, SVT-AV1 visual-quality tune.
- **New icon** (Fe 26 glass) in the exe, taskbar and top bar.
- Safe Game Capture, Source Clone, Track Matte transitions, OBS-style Add Source dialog, undo/redo,
  audio sync offset, per-scene transitions, projector and multiview windows.
- Renamed from Ember Studio to Ferrous (settings migrate automatically).
- Leaner build: trimmed eframe and env_logger default features.
