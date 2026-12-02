# Changelog

Newest first. Each entry lists what changed for users; the detail and test evidence live in
[`docs/PROGRESS.md`](docs/PROGRESS.md).

## 1.1.4 - the performance and resource release

The patch after 1.1.2. The renderer keeps the preview on the window's GPU device, composes auxiliary
previews at their target size, culls filtered-offscreen layers before the memo, converts NV12 on the
GPU at the output geometry and pools conversions by geometry; software encoders and media sources
read NV12 instead of BGRA, Link JPEGs are sent at the receiver's size, and encoder sessions
reconfigure in place. There are no new editing features and no protocol changes, so a 1.1.2 PC and
a 1.1.4 PC can still connect.

### Renderer and GPU
- **Preview**: profiles without an explicit setting default to the window-device preview when the
  window and compositor share a D3D12 device, with automatic fallback to the preview-sized read-back;
  about 0.30 ms per preview frame is removed.
- **Auxiliary previews**: projector and multiview draw at their own target size instead of composing
  the full canvas and downscaling on the CPU (projector 2.345 -> 0.551 ms, 4.26x; multiview
  0.305 ms), publish one preview late, and no longer poll the aux read-back on the render thread.
- **Culling and memo**: Chroma Key, Colour, LUT and Matte layers that are fully offscreen are culled
  before the memo and compose; only Scroll may paint outside its box.
- **Lanczos and binds**: separable weights are hoisted (84 -> 24 `sin` per pixel, identical hash),
  layer binds are kept two frames, the NV12 source bind group is created once, and the aux read is
  one memcpy.
- **NV12 output**: conversion is timed (`yuv_ms` is real, 0.012 ms at 1080p) and read-back bytes,
  read-backs per 100 frames, NV12 conversions and GPU copies are counted.
- **Scaled NV12**: the GPU converts straight to the output geometry (1440p -> 1080p
  4.278 -> 0.730 ms, 5.86x; 1440p -> 720p 4.334 -> 0.555 ms, 7.80x); end to end
  4.975 -> 0.574 ms CPU (8.67x) and 14.7 -> 3.1 MB read back, with 60 scaled frames and 0 BGRA
  read-backs. Multiple geometries share one compose and a pooled conversion (13.259 -> 2.430 ms,
  5.46x).
- **Adaptive two-plane scaling**: a fused pass at up to 1.5x saves 11/22 MB of intermediate memory
  with no regression; above 1.5x the exact previous path is kept, and no case regresses by more than
  0.02 ms.
- **Low GPU mode**: Off/Balanced/Low/Quality caps the preview, multiview and projector cadence and
  the hidden-source grace period, with adaptive steps; output recipes are untouched.

### Pipeline and encoders
- **Software NV12**: libx264 and libx265 read the compositor's NV12 instead of BGRA plus a CPU
  conversion; 54.80 dB / 0.9999 SSIM / max 1 LSB, and a decoded CQP-23 frame is byte-identical to
  the old I420 pipe.
- **Link JPEG**: JFIF NV12 is requested at the receiver's geometry, 47.03 dB against the canvas
  JPEG downscaled; the wire header carries the receiver size and Link stays protocol v4.
- **Link TS**: the sender scans and frames TS packets in one pass (0.010 -> 0.0035 ms per 1440p60
  frame) and the muxer writes in place (0.0057 -> 0.0035 ms), byte-identical.
- **CPU converter**: BGRA -> NV12 is 2.73 -> 2.00 ms at 1440p -> 1080p (-27%) and 1.23 -> 1.02 ms
  at 1080p -> 720p (-17%), byte-identical to the frozen scalar formula.
- **Browser**: new sources capture at their displayed size with 2x supersampling (7.4 / 29.1 ->
  3.3 ms decode for a 1600x900 / 4K page shown at 640x360, 51.63 dB / 0.99989), and UI frames decode
  from PNG by default (7.91 -> 2.59 ms; flat 3.11 -> 1.71; alpha 2.26 -> 1.13; pixel-identical).
- **Media and cameras**: hardware-decoded NV12 stays on the GPU: 0.73 -> 0.055 ms at 1080p,
  1.77 -> 0.064 at 1440p and 3.72 -> 0.113 at 4K, 0 LSB; the camera path shares the helper.
- **Encoder sessions**: single-output sessions reconfigure in place (1.95 ms without B-frames,
  3.85 ms with look-ahead and 2 B-frames, versus 37-54 ms to initialise), with one IDR and
  continuous PTS; shared-hub and multi-consumer plans still restart. The slot ring moves from 3 to 4
  (28 -> 23 repeats under a 300 ms stall, about 20% fewer, for 1.9 ms mean latency), workers get the
  right priority, and split-frame encoding uses two NVENC engines for HEVC/AV1 where allowed,
  quality-neutral.
- **Encoder sharing**: exact-config consumers share one encoder; 3 consumers resolve to 2 hubs,
  saving a session, device/context, four BGRA slots, the NV12 pool, one video-processor pass and one
  canvas copy per frame, with one `Arc` packet per frame for every sink.
- **P6/P7 multipass**: the surface pool and priming follow FFmpeg/OBS, fixing the status-8 failure:
  264.9 fps at 1080p and 143 fps at 1440p, with P5 at 301.8 fps.

### Quality
- The projector auxiliary preview is bit-identical (max delta 0, PSNR inf); identity filters and
  offscreen culling leave visible pixels untouched; the Lanczos change is hash-identical; the CPU
  converter and Link TS paths are byte-identical; browser PNG output is pixel-identical;
  media/camera textures are 0 LSB; scaled NV12 is 54.8 dB / 0.9999 SSIM with a 1 LSB maximum.

### Fixed
- P6/P7 full-resolution multipass no longer fails with status 8 in the in-process NVENC encoder.
- The NV12 output stage reports real timings instead of `NaN`, so its cost is measurable.

### Build and release
- Version 1.1.4. Full suite: 565 passed, 60 skipped; format, clippy and rustdoc clean.

## 1.1.2 - the latency and robustness release

The follow-up to 1.1.1. The path from source to screen and speakers is shorter, a live Link session
survives network and GPU-ring stalls instead of degrading, and plugin editors, scene saves, imports
and diagnostics no longer block the window. There are no new features and no protocol changes, so a
1.1.1 PC and a 1.1.2 PC can still connect.

### Performance and latency
- **VST3**: the editor draws from a snapshot instead of holding the audio chain lock; parameter and
  state saves take short locks, per-block arrays are reused, editor creation is a detached worker
  with a deadline, and a new filter chain is prepared then swapped in.
- **Audio**: per-channel drift correction targets a 25 ms queue with a 5 ms deadband; subscriber
  queues are about 80 ms with counted drops; dead device streams clear the channel and expose the
  error; every output track gets asynchronous resampling, one write per 10 ms chunk and a write
  timeout; the Soundboard pushes nothing while idle.
- **Link audio**: received audio is scheduled on the video clock instead of playing on arrival, with
  a bounded queue and a slow delay ramp.
- **Link transport**: separate audio/stream budgets with drop-oldest and a 1 s stall timeout, faster
  jitter recovery that snaps back after 5 clean seconds, TCP keepalive and an 8 s no-data deadline, a
  full GPU ring skips one frame instead of disabling zero-copy, two-buffer JPEG decode pools, a
  reorderer that skips a missing sequence after one frame period, one-copy frames, and capped
  workers and clients.
- **NVENC**: repeats re-encode the last registered frame without a full-frame copy, free slots are
  scanned, pending pictures are flushed on end, and input references are released by the output's
  own timestamp so B-frames/lookahead cannot release a texture still in use.
- **Engine and render**: vertical GPU NV12 output gets its planes; vertical/Studio previews compose
  only when due and shown; projector, multiview, Studio Mode, Link-scene and source views use an
  auxiliary slot so the program frame is not discarded; the source projector caches and converts in
  chunks; transitions reuse scratch frames and luma maps; the stinger source is created and reaped
  off the render thread; a single-item nested scene composes at its visible size (or passes through
  when it fills its parent) while multi-item and rotated scenes keep the full-canvas path.
- **Link encoder**: a hardware Link listens without an encoder and creates one for its first
  viewer; encoders are tagged by Link and released when the Link is disabled or removed, with
  teardown on a worker.
- **Output**: live streams use a 32-packet input queue and a 256-packet mux queue while files and
  replay keep deep queues; a stalled encoder's debt is capped at 12 frames; a replay save has a 60 s
  deadline and bounded joins.
- **UI**: setup and preset benchmarks cancel and refuse concurrent runs; OBS import, diagnostics,
  screenshots, scene saves and the GoXLR probe run off the UI thread; dock snapshots, pad hotkeys and
  the projector title are cached; the Petals grid is one texture; failed OBS property reads retry
  after 5 s; Link discovery starts when it is needed.
- **Runtime**: a 1 ms process timer, an encoder probe cached by FFmpeg build and GPU (Re-scan
  refreshes it), background FFmpeg helpers below normal priority, a 10 MB log rotation, and a
  kill-on-close job object for child processes.
- **Core and capture**: a 64 MB frame-pool byte cap with an uninitialised take path for readbacks,
  and text sources reload from a watcher thread instead of the render loop.

### Fixed
- Vertical outputs that take GPU NV12 now receive planes.
- A memoised preview frame is no longer re-published to the window-vertical output.
- Virtual camera Media Foundation startup and shutdown are balanced on every path.
- Gift-image downloads time out instead of hanging, and the crash filter has a re-entry guard.
- Child processes such as FFmpeg and the OBS host cannot outlive Ferrous.
- Monitor output converts every sample format the device reports and writes one sample per frame on
  mono devices; capture and monitor callbacks register with MMCSS.
- A browser dock hidden for 45 s releases its page (profile and sign-in kept), and projectors and
  multiview stop composing and uploading while hidden.
- Network media probes time out, looping media reuses its concat list, and undo/redo are both capped
  at 100 steps.

### Build and release
- Version 1.1.2.

## v1.1.1 - the performance and field-fix release

This release is about cost, not features. The compositor, captures and audio engine stop working
when nothing can see the result, a live Link allocates less per frame, and the window stays
responsive while idle. There are no protocol changes, so a 1.1.0 PC and a 1.1.1 PC can connect.

### Performance
- **Idle preview**: the canvas is composed only when the preview is due; an unchanged scene with a
  GPU preview is served from the memo, and the virtual camera is fed at 30 fps instead of on every
  composed frame.
- **Preview cap**: an unlimited preview is held to the window's redraw rate.
- **Capture at the canvas rate**: display/window/game capture, FFmpeg and Media Foundation media and
  browser screencasts no longer run faster than the canvas; HDR tone-mapping reuses its source view.
- **Browser idle**: an unpolled browser source stops its screencast and image decode after a second.
- **Audio**: muted channels skip the VST3/RNNoise chain, mix and monitor buffers are reused,
  monitoring pushes nothing when idle, and the Soundboard caps voices and decoded audio.
- **Link**: lossless and JPEG codec scratch buffers are reused, and JPEG decode skips the alpha
  write. The encoded bytes are unchanged (tested).
- **UI**: the frame cap does not sleep the UI thread, layout is saved only when it changes, GoXLR
  detection backs off with no device, TikTok starts on first use, shutdown has no fixed wait, an
  idle profile is not rewritten, and effect-panel bookkeeping no longer grows.
- **System monitor**: starts paused and samples only while Stats or Performance is open.

### Fixed
- The Windows version resource reports the real build version; it was fixed at 1.0.0.
- Scene collections keep the previous copy as a `.bak`.
- Crash reports are pruned to the newest five at startup.
- The preview redraws after a scene change or a transition ends, and after a preview resize.
- TikTok LIVE events, gift textures, failed image URLs and downloads are bounded; Link discovery
  remembers a bounded number of names.
- Rust dependencies updated, with the Windows crates kept on one generation.

### Build and release
- Media, multitrack and transition tests wait for the engine instead of sleeping a fixed interval.
- CI uses `actions/checkout` 7.
- Version 1.1.1.

## v1.1.0 - the full-source reconciliation

This release brings the newer full source together with the security, UI and release work from the
1.0.2-1.0.3 line. The newer source contributes GoXLR, Soundboard, the TikTok LIVE dock/chat,
Bloodmoon, native Link decoding, HDR capture and the later performance passes; this line contributes
Link protocol v4, diagnostics, the update check, the calmer UI, accessibility, fuzzing and the
release tooling.

### Security
- **Ferrous Link protocol v4**: SPAKE2 (ristretto255) replaces the PIN/SHA-256 verifier. No offline
  verifier is sent, fresh ephemeral secrets give forward secrecy, and the `Hello` is the PAKE
  associated data. Both PCs must run this build; older peers get the "different version" message.
- A PIN-protected receiver refuses an unencrypted sender; handshakes are capped at 64 KB; one source
  IP is limited to 12 attempts per 10 seconds; a failed OS random generator fails closed.
- Weekly cargo-fuzz targets cover the framing, `Hello`, discovery, AEAD, codec-header and PAKE
  parsers.

### New from the newer source
- **TikTok LIVE dock and chat**: sign in, create the room with title/category, hand its server/key to
  the stream, and show chat, gifts, follows and live numbers.
- **Soundboard**: pads with custom files, OneShot/Loop/Hold, per-pad volume/colour, global hotkeys,
  ducking, and synthesized starter sounds.
- **GoXLR / GoXLR Mini**: detects the device by name and adds System/Game/Chat/Music/Sample and the
  Chat Mic as mixer channels.
- **Bloodmoon** theme effects, native Link decoding, GPU ring buffers, TS demux, HDR capture and the
  later camera/media/output optimizations.

### UI and accessibility
- One **Project** menu; the Edit menu is gone (Transform is in the source menu, Settings is in File,
  the ⚙ button and **Ctrl+,**). Five top-bar menus in Advanced.
- Controls puts Record and Stream first; replay, the virtual camera and Studio Mode sit in a
  self-opening **More** row.
- Settings shows five everyday tabs and puts Hotkeys, Ferrous Link and Advanced under **More**;
  search focuses on open, Enter jumps to the first match, Esc closes without applying.
- **Focus mode** (View) keeps only the preview and controls.
- Visible keyboard focus, keyboard source navigation, fader arrow keys, AccessKit names, and the
  calmer source rows (lock/vertical controls on hover, but still in the menu).
- **Save diagnostics** and the GitHub update check.

### Build and release
- `tools/release.py` has unit tests; the winget step updates the installer manifest's version too.
- GitHub issue forms and the `winget-pr` automation.
- Version 1.1.0; GPL-3.0-or-later because of the TikTok LIVE dock.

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
