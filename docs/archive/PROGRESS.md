# Roadmap progress log

This file tracks work through the roadmap in `README.md`, in priority order. Each entry records
what was built, how it was verified, and anything deferred (with the reason).

Verification environment: Linux build host with a software Vulkan driver (lavapipe) and FFmpeg 6.1.
Windows-only code paths (Windows Graphics Capture, DirectShow devices, WASAPI) can't run here; they're
called out as **Windows-untested** and are covered by the GitHub Actions Windows build.

> **Historical (2026-12-09).** This is the work log through the 1.1.0/1.1.1 releases; it stops at
> **1.1.1 (2026-12-01)** and its "not yet"/"deferred" notes describe that tree, not HEAD. The live
> log is [`REBUILD-PROGRESS.md`](REBUILD-PROGRESS.md); the current backlog is
> [`AUDIT-SUMMARY.md`](AUDIT-SUMMARY.md). Nothing below is edited — it is the record of what was
> built and how it was verified in that era (Linux host, lavapipe), including the items that have
> since landed.

**Summary (end of this pass):** all 8 roadmap priorities, the README's to-do list and 6 requested
additions are done. There are 126 automated tests (unit plus end-to-end through real FFmpeg,
sockets, Vulkan, Chrome, a real VST3 plugin and the real libobs), all passing, and the source is
about 24,000 lines of Rust. The whole workspace also type-checks for Windows from this Linux host.
Items marked *deferred* or *Windows-untested* below say why.

| # | Priority | Status |
|---|---|---|
| 1 | GPU compositor | done (zero-copy encode still deferred; see the to-do section) |
| 2 | Webcam and media sources | done |
| 3 | Filters | done (VST3 hosting added) |
| 4 | Studio mode and transitions | done |
| 5 | Replay buffer, virtual camera, multitrack, app audio, monitoring | done (virtual camera added, Windows-untested) |
| 6 | Hotkeys, text, browser source, nested scenes | done |
| 7 | Remote API and plugins | done (OBS plugin bridge built for sources) |
| 8 | Auto-config, profiles, OBS import | done |
| + | Ferrous Link (obs-teleport successor) | done |
| + | TikTok Kit | done |
| + | Toggleable docks, Stats dock, Performance Monitor | done |
| + | First-run setup benchmark, ingest ranking, layout persistence | done |
| + | Modular docking with snap-in-place | done |
| + | README to-do list + animated mixer | done (see the last section) |

---

## Whole-app X3D / dual-CCD scheduling (done)

- `ferrous-core::cpu`: detects the two L3 groups with `GetLogicalProcessorInformationEx(RelationCache)`;
  the larger group is the game/X3D CCD, the smaller one the frequency CCD. Only group 0 / <=64 CPUs
  is split; single-L3 CPUs fall back to all cores.
- `CpuMode { Auto, Always, Off }` (settings `cpu_mode`, default Auto). Auto polls the foreground window
  every 2 s and confines the process while a visible, monitor-filling non-shell app is focused;
  Always applies immediately; Off never changes affinity. `SetProcessAffinityMask` is intersected with
  the process's original mask, and the original is restored when the game leaves. Descendants are
  set best-effort through a Toolhelp snapshot (FFmpeg/WebView2 already running).
- Engine calls `configure` at startup and on settings changes. Link JPEG/lossless workers are sized
  from the frequency CCD and lowered to below-normal priority so UI/audio preempt them; per-thread
  Link pinning was removed in favour of the process-wide mask.
- Settings UI: **Video → Advanced rendering → CPU placement (X3D)** with Auto/Always/Off and a
  `Detected: game CPUs 0-15, Ferrous CPUs 16-31` line. The old Link-only row is gone.
- Verified: `cargo check -p ferrous --bins`, clippy `-D warnings`, `cargo test -p ferrous --bins`
  (53/53), `cargo test -p ferrous-core` (33/33), `cargo test -p ferrous-engine --lib` (12/12),
  `cargo test -p ferrous-link` (30 unit + 14 e2e). Detection on the 7950X3D reports
  `game CPUs 0-15, Ferrous CPUs 16-31`. In this harness every process starts on CPUs 16-31
  (the job/session affinity), so the split/restore path no-ops here; the all-core restore is
  covered by the original-mask intersection logic, not a live all-core run.

## P0 interface shell: glass, tab bars, chrome, mixer (done)

- `theme.rs`: white glass film (`panel_fill`), lavender `line_soft`, `faint`/`on_accent`, 2.7%
  glass chrome, corrected backdrop alpha/falloff, `glass_body` top-to-bottom film, subtle dock
  sheen, diagonal primary-button gradient with shadow, variable Segoe UI ordering.
- `layout.rs`: 36 px Glass tab bars, uniform 16 px body radii, 9 px glass gap, soft tab-body
  stroke/fill.
- `app.rs`: tab bars visible on every dock (corner-title path removed); 46 px top bar with
  gradient logo, brand, version chip, 28 px nav and Simple/Advanced; 30 px status bar with top
  hairline; rounded preview with inside ring and PROGRAM/fps badges; controls ordered Streaming →
  Recording → Replay → Save Replay → Virtual Camera → Settings/Recordings; `mixer::strip` wired
  into the vertical branch.
- `mixer.rs`: public `StripState`/`StripResponse`/`strip` API; strip card, two-line name, M/S
  tags, cubic dB scale, two 7 px gradient meters with hold lines and clip LED, monitor footer.
- `settings.rs`: fresh profiles default to the vertical strip mixer.
- Verified: `cargo fmt --all -- --check`, `cargo check -p ferrous --bins`, clippy with `-D
  warnings`, `cargo test -p ferrous --bins` (53/53). A screenshot from a temp Studio Glass profile
  confirms visible tab bars, the glass film, top/status chrome, the gradient primary action and
  the vertical strips (the unrelated Windows Security prompt for the OBS host blocked the preview
  centre).

## Profile cleanup and uninstaller data removal (done)

- `Settings::sanitize` now maps every old interface id to a current style and writes it back, so a
  saved `thunderhead`/`vapor`/`synthwave`/etc. becomes `glass`, `amoled`/`bloodmoon` become
  `broadcast`, and `ember` becomes `graphite`. A migrated glass theme with `glass = 0` becomes Full
  instead of a flat solid panel. The unused `gore` field is removed.
- `theme::index_of` uses the same mapping, so the Settings style cards select the migrated style.
- Installer: the uninstaller asks whether to remove `%APPDATA%\Ferrous Studio`,
  `%LOCALAPPDATA%\Ferrous Studio`, the older `%APPDATA%\Ferrous` and `%APPDATA%\EmberStudio`
  folders, the VCam/obs temp files, and stale browser/loop scratch in `%TEMP%`. Recordings are not
  touched. Silent uninstall keeps data unless `/CLEAN=1`.
- Verified: `cargo test -p ferrous-core settings::tests`, `cargo test -p ferrous --bins` (53/53),
  clippy with `-D warnings`, and the installer script compiles with Inno Setup 6.7.4.

## Ferrous Link: static hold and X3D CPU placement (in progress)

**Problem.** A connected hardware Link re-encoded the previous picture at the canvas rate when the
scene was unchanged. With no sources, an empty 1440p60 HEVC Link sat at ~53% GPU (Task Manager 3D),
because `Encoder::tick` → `repeat()` did a full NV12 copy and NVENC encode every tick. UI/preview FPS
caps did not help: they do not change the canvas/Link clock.

**Built**
- `ferrous-nvenc`: `Job::Idle` (advance PTS, no copy/encode), `GpuEncoder::hold_static`, per-encoder
  `force_keyframe`, and a catch-up cap (8 frames) so a held/paused output cannot burst a backlog.
- `ferrous-render`/`ferrous-engine`: `hold_static` is set only for hardware Links; recordings and
  streams keep constant-rate repeats. The render loop draws a real keyframe when a receiver connects
  and about once a second while the canvas is still (the receiver's stall watchdog is 3 s), so the
  receiver's existing "hold the last picture" path covers the gap.
- `ferrous-link` JPEG/Lossless workers are sized from the frequency CCD and run below normal
  priority. The old per-thread pinning was replaced by the whole-app process mask (see
  **Whole-app X3D / dual-CCD scheduling** above), so the setting is now
  **Settings → Video → Advanced rendering → CPU placement (X3D)**.
- Hardware Link preset button **Gaming** (P5, 40 Mbps) and corrected GPU-cost hints.

**Verified**
- `cargo check -p ferrous --bins`; `cargo fmt --all -- --check`.
- `cargo clippy -p ferrous-nvenc -p ferrous-link -p ferrous-render -p ferrous-engine -p ferrous-core -p ferrous --bins -- -D warnings`.
- `cargo test -p ferrous --bins` (56/56); `cargo test -p ferrous-nvenc -p ferrous-link -p ferrous-core`
  (link 30 unit + 14 e2e, core 38, nvenc 3).
- CPU detection on the 7950X3D test PC: `game CPUs 0-15, Ferrous CPUs 16-31`. The detection test
  only reads/prints; it never changes the test process's affinity.
- **Windows-untested:** the end-to-end visual result of holding a hardware Link (no GPU available in
  the Linux CI path). The link e2e suite's `static_scene_repeats_and_late_joiners_get_the_picture`
  still covers the JPEG/lossless repeat path.

## 0. Interface styles: Graphite, Studio Glass, Broadcast (in progress)

The three concept directions in `docs/design/ui-concepts.html` are implemented as the only styles;
the old ten themes are gone.

**Built**
- `app/src/theme.rs`: palette core over `Shell { Graphite, Glass, Broadcast }`, three palettes
  (`graphite`, `glass`, `broadcast`), per-style radius / tab / pad / gap, token helpers
  (`shell()`, `radius()`, `radius_sm()`, `tab_height()`, `pad()`, `gap()`, `uppercase_headers()`,
  `font_mono()`, `font_display()`, `font_ui()`, `label()`), and `index_of()` mapping old saved theme
  ids to the closest new style.
- `app/src/fonts.rs`: UI / Display / Mono families from the OS (Segoe UI, Semibold, Consolas) with an
  egui fallback, one atlas at start-up, installed by the theme.
- `app/src/icons.rs`: monochrome vector icons on a 16×16 grid, drawn with egui shapes, no font/texture.
- `app/src/layout.rs`: 34 px tab bar, top-only radius on tab chrome, `radius()` on tab bodies, 12 px
  body padding, accent focus outline.
- `app/src/widgets.rs`: pill, section title, toolbar (one row of equal icons shrinking together), big
  action buttons with centred icon + label, focus stroke.
- `app/src/app.rs`: sources dock toolbar uses vector icons; source context menu leads with Raise /
  Lower; per-frame theme calls go through a change-driven `sync`.
- Backdrops are static: Studio Glass paints its glows once and holds; animation and drift are gone.
- Weather, gore and moving-background effects are removed with the old themes; `fx`/`gore` are deleted.

**Verified**
- `cargo test -p ferrous --bins`: 53 tests pass.
- `cargo clippy -p ferrous --bins -- -D warnings`: clean.
- `cargo fmt --all -- --check`: clean.

**Deferred**
- Real-hardware screenshot pass of all three styles (1440p stream, two-PC Link, real camera shared
  texture, 4K/HDR soak, AMD/Intel Link, GoXLR/TikTok, VST3 editors); the live-window validation list
  from the earlier theme work is unchanged.

---

## 1. GPU compositor: done

**Built**
- `ferrous-render/src/gpu.rs`: a wgpu compositor (Direct3D 12 or Vulkan on Windows) with one WGSL
  pipeline. Each layer is a textured quad with crop via UV, bilinear sampling, and opacity. It uses
  straight-alpha "over" blending into an opaque BGRA canvas, then reads the canvas back for the encoders.
- Source textures are cached by frame identity. Static sources (images, colors) upload once instead
  of every frame, and textures are freed when a source leaves the screen.
- `Renderer` enum in `ferrous-render` picks GPU or CPU. The engine uses GPU by default and falls back
  to CPU with a notification if no adapter exists. Settings > Video > Compositor can force CPU, and
  the status bar shows which compositor and adapter are active.

**Verified**
- `gpu_matches_cpu`: GPU output matches the CPU reference compositor on a gradient that's scaled up
  3×, plus overlapping semi-transparent layers. Mean per-channel difference is under 0.5, max is 8 or
  less (bilinear rounding). This ran on a real Vulkan adapter (lavapipe).
- The test also checks that textures are reused between frames (3 layers give 3 cached textures).
- `records_with_gpu_compositor`: a full recording through the GPU path. An extracted frame is
  identical to the CPU-path recording.

**Deferred**
- *Zero-copy hardware encoding* (handing the D3D11/D3D12 canvas texture straight to NVENC/AMF/QSV
  without CPU readback). This needs FFmpeg's `d3d11va` hwframes or the vendor SDKs linked in-process,
  and a Windows GPU to validate. The CPU readback works at 1080p60. 4K60 is the case that needs zero-copy.
- *Capture to GPU without a CPU copy*. Windows Graphics Capture already produces a D3D11 texture, but
  sharing it with the wgpu device needs D3D11-D3D12 interop. This can't be tested on this host.

---

## 2. Webcam and media sources: done

**Built**
- `ferrous-capture/src/ffsource.rs`: sources decoded by FFmpeg (one FFmpeg process per source).
  Frames arrive as BGRA on stdout. The source's audio arrives as 48 kHz float over loopback TCP,
  with the frame size taken from FFmpeg's own startup output.
  - **Video Capture Device**: webcams and capture cards via DirectShow (V4L2 elsewhere). Optional
    resolution and FPS, plus an optional paired audio device for capture-card audio. Dead devices
    are reopened automatically.
  - **Media Source**: any file or network URL FFmpeg can read (MP4/MKV/MOV/WebM, audio-only files,
    HLS, RTMP, SRT). Plays in real time, with loop and hardware decoding (`-hwaccel auto`) options.
  - Device listing parses `ffmpeg -list_devices` output in both the old and new formats.
- **The mixer now has dynamic channels.** Sources with audio get their own mixer channel (volume,
  mute, meter), which disappears when the source is removed. This also laid the groundwork for
  priorities 3 and 5: per-channel filter chains, a 6-track bitmask, and a monitoring mode.
- GUI: "Video Capture Device" and "Media Source" in the add menu, a properties editor for each, and
  the mixer lists source channels.

**Verified**
- `media_source_video_and_audio_reach_recording`: generates an MP4 with a test pattern and a 440 Hz
  tone, adds it as a media source, records 3 s, then checks the recording. Audio is present (mean
  -24 dB, not silent) and an extracted frame shows the clip composited at the right spot.
- Unit tests cover DirectShow listing (both FFmpeg output formats) and rawvideo size parsing.

**Windows-untested:** opening real DirectShow devices. The argument format follows FFmpeg's documented
`video=<name>:audio=<name>` syntax.

**Deferred:** native Media Foundation capture (lower latency than going through FFmpeg, and exposes
camera controls such as focus and exposure). The FFmpeg route covers the same devices today.

---

## 3. Filters: done (VST hosting deferred)

**Built**
- **Video filters** (`ferrous-render/src/filters.rs`) run on a source's frame before compositing,
  per scene item, in any order, and each can be switched on or off:
  - **Chroma key**: same maths as OBS's shader (CbCr distance, similarity, smoothness, spill
    desaturation). The 1–1000 slider ranges match OBS, so values carry over.
  - **Color correction**: gamma, contrast, brightness, saturation, hue shift, opacity (OBS ranges).
  - **Scroll**: horizontal and vertical with wrap-around.
  - **Apply LUT**: loads `.cube` 3D LUTs with trilinear lookup and an amount slider. A bad file
    shows an error on the source instead of breaking the scene.
- **Audio filters** (`ferrous-audio/src/filters.rs`) run per mixer channel, before the fader:
  - **Noise suppression** (RNNoise, via the pure-Rust `nnnoiseless` port).
  - **Noise gate** (open/close thresholds, attack, hold, release).
  - **Compressor** (ratio, threshold, attack, release, makeup).
  - **Limiter**.
  - **Gain**.
  - Defaults match OBS's.
- Settings are saved with the scene item (source filters) or in settings (Desktop/Mic filters).
- GUI: a reusable filter-chain editor (add, enable, reorder, remove), shown under source Properties
  and in each mixer channel's ⚙ window.

**Verified**
- Video filter tests:
  - The chroma key removes a real green-screen colour while a skin tone keeps full alpha.
  - Colour correction leaves the image unchanged at default settings, and brightness and
    desaturation behave as expected.
  - Scroll wraps correctly.
  - An identity LUT is lossless, an inverting LUT inverts, and malformed LUTs are rejected.
- `chroma_key_filter_applies_in_engine`: a keyed green layer reveals the red layer under it in the
  live engine output.
- Audio filter tests:
  - The gate fully silences a -40 dB signal and reopens for loud input.
  - A 4:1 compressor at -20 dB brings a full-scale sine to about -15 dB.
  - The limiter never exceeds its ceiling.
  - RNNoise cuts fan-like noise by more than 10 dB.

**Deferred**
- *VST 2/3 plugin hosting.* VST3 needs the SDK bindings plus a native plugin editor window, and real
  plugins to test against, so it belongs with the Windows test pass. VST2 is discontinued by
  Steinberg. The filter chain has a clear slot for it.
- *GPU versions of the filters.* They run on the CPU (rayon-parallel) on the source frame. Moving them
  into the wgpu compositor as shaders comes after zero-copy capture.

---

## 4. Studio mode and transitions: done

**Built**
- **Transitions** run in the engine whenever the program scene changes, from any trigger (click,
  Transition button, and later hotkeys or the remote API).
  - Cut, Fade, Fade to Color, Swipe (incoming slides over), Slide (incoming pushes the outgoing out)
    in four directions, and Stinger.
  - Durations are set in milliseconds, with smoothstep easing.
  - Stinger plays any video FFmpeg can decode over the switch (alpha-capable formats such as WebM
    VP9 work) and cuts the scenes underneath at a set cut point.
  - The transition settings are saved with the scene collection.
- **Studio mode** shows an editable Preview on the left, live Program on the right, and transition
  controls in the middle (Transition button, type, duration, type-specific options). Clicking a scene
  in studio mode loads it into Preview, and the live scene is marked ●. The engine renders the
  preview scene separately at 30 fps, so editing never touches the live output.
- **Also fixed:** in Auto mode, a *software* GPU adapter (llvmpipe, Microsoft WARP) is now rejected
  in favour of the faster CPU compositor. Without this, PCs with no real GPU got a slower render path.

**Verified**
- Transition tests:
  - A fade is fully A at 0, fully B at 1, and 50% at the midpoint.
  - A left swipe has the incoming scene on the right edge halfway through.
  - A slide moves the outgoing scene's edge by half the width at 50%.
  - Fade to colour hits the colour at the midpoint.
- `fade_transition_and_studio_preview` (live engine):
  - Studio preview renders scene 2 while program shows scene 1.
  - Switching program produces an intermediate value mid-fade, then the target.
- `stinger_transition_overlays_video`: a red stinger clip appears over the program during the switch.
- GUI screenshot shows Preview (empty "BRB") and Program (live scene) side by side with the controls.

**Deferred:** luma wipes (need a bundled wipe-image library), and per-scene transition overrides.
Both are small additions to `TransitionKind`.

---

## 5. Replay buffer, multitrack, application audio, monitoring: done (virtual camera deferred)

**Built**
- **Replay buffer**: a third output type that encodes into rolling 2-second MPEG-TS segments with a
  keyframe forced on every boundary. **Save Replay** joins the newest segments covering the
  configured length (5–600 s) into MKV/MP4/MOV without re-encoding, in the background, and saves it to
  the recordings folder. It has its own Start/Stop and Save buttons.
- **Multitrack audio**: the mixer produces 6 independent track mixes.
  - Every channel (Desktop, Mic, each source) has track checkboxes and is mixed only into the tracks
    it's assigned to.
  - Recordings and replays write any set of tracks as separate, titled audio streams ("Track 1"…).
  - Streaming picks one track, e.g. stream without music on Track 1 while recording music on Track 2.
- **Audio monitoring**: per channel, Off / Monitor only / Monitor and output, played through a
  selectable output device. Latency is capped at about 100 ms, and there's a warning when monitoring
  desktop audio would echo.
- **Application Audio Capture** (Windows-only): new source type that captures a single app's sound
  via WASAPI process loopback (Windows 10 2004+), the mechanism OBS's equivalent uses. Apps are listed
  by the process names of open windows.

**Bug found and fixed while testing:** with more than one audio track, FFmpeg deadlocked. It reads
data from input N before it starts listening on input N+1, but the writer only sent data once every
track had connected. Each track now has its own writer thread.

**Verified**
- `multitrack_recording_routes_sources`: a tone source assigned to Track 2 only, recording Tracks 1 and 2.
  Track 1 measures -91 dB (silent) and Track 2 -24 dB (the tone).
- `replay_buffer_saves_clip`: 9 s of buffering with a 4 s setting gives a valid 4.1 s file.
- All 9 end-to-end engine tests pass together.

**Windows-untested:** application audio capture and monitoring playback (this host has no audio devices).

**Deferred: virtual camera.** A Windows virtual camera needs a registered DirectShow filter DLL, or on
Windows 11 a Media Foundation virtual camera COM source. Both are separate signed binaries that need
an installer and real webcam-consuming apps to validate. The planned approach is a small C++/Rust
`mfcamera` DLL fed from shared memory, the same design as OBS's `obs-virtualcam-module`.

---

## 6. Hotkeys, text, browser source, nested scenes: done

**Built**
- **Global hotkeys** (`app/src/hotkeys.rs`) use the system-wide hotkey API, so they work while a game
  has focus.
  - Actions: start/stop recording, streaming and replay buffer; save replay; switch to a named scene;
    studio-mode transition; show/hide a named source; mute/unmute a mixer channel.
  - Keys use friendly names ("Ctrl+Shift+R", "F9", "Alt+1"), with live ✔/✖ validation in
    Settings > Hotkeys. Conflicts with other apps are reported.
  - The app's buttons and the hotkeys now go through one `perform(action)` entry point, which the
    remote API (priority 7) reuses.
- **Text source** (fontdue rasteriser): any TTF/OTF by path or by file name in the Windows Fonts
  folder (default Segoe UI). Size, colour, outline (true dilated outline, 0–32 px), background colour,
  left/center/right alignment, wrap width, and **read from file** (re-read every second, for
  now-playing text, counters and the like).
- **Browser source**: renders any URL (alert boxes, chat widgets, TikFinity/StreamElements overlays)
  in headless Microsoft Edge, which ships with every Windows 10/11 PC, or Chrome, driven over the
  Chrome DevTools Protocol. The page background is transparent, like OBS, with configurable size and
  FPS and custom CSS injection. Frames arrive only when the page repaints, so static overlays cost
  almost nothing.
- **Nested scenes**: a scene can be added as a source in another scene, then scaled, cropped and
  filtered like any source. Nested scenes are composited onto a *transparent* canvas, so lower layers
  show through. Nesting depth is capped at 4, which also makes self-referencing scenes harmless.

**Verified**
- `renders_page_with_transparent_background`: a real Chrome instance renders a page. The red box
  appears at the right spot, and the empty page area has alpha 0.
- `renders_text_with_ink_and_outline`:
  - Text produces opaque glyph pixels.
  - Multi-line text is taller.
  - An outline adds dark pixels.
  - The wrap width constrains the frame.
- `text_source_renders` and `nested_scene_source` (live engine): the nested scene shows up scaled into
  the bottom-right quarter with black elsewhere, and a deliberate cycle (A contains B contains A)
  renders without hanging.
- Hotkey parsing accepts friendly combos and rejects invalid ones.
- All 11 engine end-to-end tests pass.

**Notes and deferred items**
- Browser source *audio* isn't routed to the mixer yet (the browser runs muted). It could be added by
  pointing Application Audio Capture at the browser's process. *Interaction* (clicking into the page)
  isn't implemented.
- Groups (several sources moved as one) aren't separate from nested scenes yet. A nested scene covers
  most uses.
- Hotkey *registration* is Windows-untested (this host's test run has no desktop session). Parsing
  and dispatch are tested.

---

## 7. Remote API and plugins: done (OBS plugin bridge designed, not built)

**Built**
- **obs-websocket 5.x-compatible server** (`crates/ferrous-remote`). It implements the real
  protocol: Hello/Identify handshake, the `obswebsocket.json` subprotocol, SHA-256
  challenge/response authentication, requests, request batches (with `Sleep`), event subscriptions,
  and the standard status and close codes.
  - **36 request types**, including:
    - Scenes and studio mode: scene list, program/preview scene get and set, studio mode, transition.
    - Scene items: list, id lookup, enable/disable.
    - Inputs: list, settings (text, URL, file, which alert tools change), mute, volume.
    - Outputs: record, stream and replay buffer start/stop/toggle/status, save replay.
    - Stats and custom events.
  - **Events** for program-scene changes, record and stream state, and studio mode.
  - Settings > Advanced has enable, port (default 4455) and password, with a warning when no
    password is set.
- **Native plugin system**: a stable C ABI (`crates/ferrous-plugin-api`, C header in
  `docs/PLUGINS.md`) for video sources, video filters and audio filters.
  - The host (`crates/ferrous-plugins`) loads DLLs from the plugins folders, checks the ABI version,
    validates callbacks, and keeps libraries loaded while instances exist.
  - Plugins show up in the Add Source and Add Filter menus, with JSON settings.
  - A complete example plugin is in `plugins/example`.
- **Settings robustness fix:** settings files with missing fields (older versions, hand edits)
  now merge with defaults instead of being discarded entirely. This was found while testing the
  remote server: a partial file silently reset everything.
- **OBS plugin compatibility:** a written design for hosting the real libobs in a crash-isolated
  helper process (`docs/OBS_PLUGIN_BRIDGE.md`), covering what will and won't work and the risks.

**Verified**
- `ferrous-remote` tests:
  - The auth algorithm matches an independent computation.
  - A real WebSocket client completes the handshake with authentication.
  - Requests return correct data and status codes (100/204/300).
  - Batches run in order.
  - Events arrive.
  - A wrong password is rejected with close code 4009.
- **Live app test:** a Python `websocket-client` script, written the same way as third-party OBS
  tools, drove the running GUI:
  - Listed 3 scenes, switched program to "BRB" (and received `CurrentProgramSceneChanged`), and
    listed scene items with OBS input kinds.
  - Got a 600 error for a missing scene.
  - Started a recording (`RecordStateChanged` event with the file path), checked its status,
    stopped it (got the output path back), and toggled mic mute.
- `loads_and_runs_example_plugin`: builds the example DLL, loads it, then runs the gradient source,
  the invert filter (pixel values check out) and the gain filter (-6 dB = 0.501×). Kind mismatches
  and unknown ids are rejected.

**Not built:** the OBS plugin bridge itself. It needs an OBS install and libobs SDK headers on Windows.

---

## 8. Auto-config, profiles and scene collections, OBS import: done

**Built**
- **Profiles and scene collections** (`ferrous-core/src/library.rs`), as in OBS: any number of named
  settings profiles and scene collections, with New, Duplicate, Rename and Remove (the last one is
  kept) from the **Profile** and **Scene Collection** menus.
  - Switching saves the one you're leaving.
  - Names are made safe as Windows file names and kept unique.
  - Existing single-file installs migrate automatically to "Default". This was checked on the test
    profile: the scenes and the current scene survived the migration.
- **Import from OBS Studio** (Scene Collection → Import from OBS Studio…): the file dialog opens in
  OBS's own scenes folder.
  - **Scenes and layout:** scenes in OBS order, the current scene, nested scenes, and groups (as
    nested scenes). Position, scale, crop, visibility and locks are kept. OBS alignment and bounding
    boxes (all 7 bounds modes) are resolved exactly once each source's real size is known.
  - **Sources:** display capture, window capture, game capture (window mode), image, colour,
    media (local file or URL), video capture device (with custom resolution), text
    (GDI+/FreeType, with font, colour, opacity, outline, background, alignment, wrap and
    read-from-file), browser (URL, local file, size, FPS, CSS) and application audio.
  - **Filters:** chroma key, colour correction, scroll, LUT, noise suppression, noise gate,
    compressor, limiter and gain.
  - **Audio and transitions:** each source's audio track assignment and monitoring mode, plus the
    default transition and its duration.
  - **Report:** anything without an equivalent (rotation, third-party sources and filters, game
    capture in fullscreen mode) is listed in an "Imported from OBS" window, never silently dropped.
- **Auto-Configuration Wizard** (Tools menu). Choose streaming or recording, 30 or 60 fps, your
  upload speed, and a platform bitrate limit.
  - It picks an encoder from what actually passed the test on this PC: NVENC > AMF > QSV > x264.
    For streaming it uses H.264 (universal ingest support); for recording it prefers HEVC/AV1.
  - It then picks the highest output resolution and frame rate the bitrate budget supports (75% of
    upload, capped). Software encoders stay at or below 1080p for live use. It drops to 30 fps
    before going below 720p.
  - Recording uses native resolution with constant quality.
  - You review the result, with the reasoning shown, before applying.

**Verified**
- `imports_obs_collection`, with a realistic OBS JSON fixture of 2 scenes and 7 sources:
  - Scene order, current scene and transition carry over.
  - Display capture keeps its monitor index, no-cursor setting, crop, scale and lock.
  - The webcam keeps its name parsed from the device id, custom 1280×720, chroma key and RNNoise,
    and tracks 1+2 with monitoring.
  - A bottom-right-aligned 480×270 scale-inner bounding box resolves to exactly (1420, 790) at
    0.375×.
  - The GDI+ text keeps its yellow ABGR colour, Arial → arial.ttf, size 48 and 3 px outline.
  - The nested scene and colour source come through.
  - The unknown source, unknown filter and rotation are all reported.
- Alignment maths: top-left is unchanged, and a centred item is offset by half its size.
- `migrate_list_rename_remove`:
  - The old settings migrate to "Default" and keep their values.
  - Name collisions get " 2".
  - Unsafe characters are sanitised.
  - The last profile can't be removed.
  - The active selection persists.
- Auto-config tests:
  - Encoder choice (NVIDIA streaming → h264_nvenc, recording → hevc_nvenc; AMD recording → av1_amf;
    CPU-only recording stays on x264).
  - 1440p60 at an 8 Mbps cap → 1080p60.
  - 4 Mbps upload → 720p and at most 3 Mbps.
  - A 4K CPU-only PC stays at or below 1080p.
- GUI screenshots: the new Profile, Scene Collection and Tools menus, and the wizard showing a
  recommendation with its reasoning.

**Deferred:** an automatic upload-bandwidth test against the platform's ingest server. It needs
platform-specific test modes (e.g. Twitch's `?bandwidthtest=true`) and a real stream key, so the
wizard asks for a speed-test number instead.

---

## Added: Ferrous Link (obs-teleport successor): done

Sends video and audio between Ferrous instances on a LAN, for example from a gaming PC to a
streaming PC (`crates/ferrous-link`).

**Built**
- **Discovery:** senders send a UDP multicast beacon every second (plus a localhost copy, so two
  instances on one PC also find each other). Receivers list senders by name, with resolution, codec
  and a PIN indicator. Manual `host:port` works too.
- **Three codecs, chosen per link:**
  - **JPEG:** the frame is split into 8 strips encoded and decoded in parallel, for the lowest
    latency. With **adaptive quality** on, the sender lowers quality (down to 35) when a receiver
    falls behind and climbs back after 3 clean seconds.
  - **Lossless + alpha:** XOR against the previous frame, then LZ4, so static areas cost almost
    nothing. Pixels arrive exactly, transparency included, which makes it ideal for overlays.
  - **Hardware (lowest bandwidth):** any FFmpeg encoder (NVENC/AMF/QSV/x264), tuned for low
    latency (no B-frames, 1 s keyframes), sent as MPEG-TS and decoded on the receiver.
- **What to send:** program output, any scene, or any single source (unaffected by its layout).
- **Per-link settings:** resolution (scaled on the sender), frame rate cap, and which audio track
  goes along (16-bit PCM, 48 kHz).
- **Pairing PIN with encryption:** the PIN derives a ChaCha20-Poly1305 key (salted per session),
  and every message is authenticated. A wrong or missing PIN is refused with a clear message.
- **Robustness:**
  - Each receiver has its own bounded queue, so a slow receiver loses frames without stalling the
    others.
  - Hardware-codec receivers that fall behind are reconnected cleanly at the next keyframe.
  - Receivers reconnect automatically.
  - Nothing is encoded while nobody is watching.
- **Stats:**
  - Sender: receivers connected, frames sent, dropped and skipped, current JPEG quality, Mbps.
  - Receiver: connection, codec, fps, Mbps, latency (clock-offset corrected via ping/pong) and RTT,
    shown live in the source's properties.
- **UI:** a Settings → Ferrous Link tab (any number of outputs), and an "Ferrous Link" source with a
  picker of discovered senders. Link audio becomes a mixer channel.

**Verified**, all over real TCP sockets:
- **JPEG with PIN:** a frame arrives with correct colour and audio arrives intact (0.5 → 0.5). On
  loopback: latency 1 ms, RTT 1 ms, about 2.5 Mbps at 320×180.
- **Wrong and missing PIN:** both refused, with "needs a PIN" for the missing one.
- **Lossless:** the received frame is byte-identical, alpha included.
- **Hardware codec:** a libx264 stream decodes with colours within tolerance.
- **Discovery:** the sender is found by name and connected to by name.
- **Adaptive quality:** a receiver that stops reading causes 136 dropped frames for that receiver,
  and JPEG quality backs off from 95 to 47.
- **Two engines:** engine A sends its program (lossless, with PIN), and engine B shows it as a
  source.
- Unit tests: AEAD round trip and counter sync, JPEG error bounds and compression, lossless
  exactness and delta size, scaling.

**Not yet:** network auto-discovery across subnets/VLANs (multicast TTL is 1 by design; use an
address). A future option is SRT transport for links over the internet.

---

## Added: TikTok Kit: done

**Built**
- **Vertical canvas (9:16).** A second canvas (default 1080×1920; 720×1280 preset) renders next to
  the main one on every frame.
  - It follows the program scene, so switching scenes switches both, but each scene has its own
    vertical layout.
  - Until an item is customised, it shows the main composition scaled to the vertical width
    (letterboxed), so nothing looks broken. Dragging or resizing an item in the vertical pane gives
    it its own placement. A 📱 toggle per source shows or hides it on the vertical canvas only.
  - Scene transitions apply to both canvases (stinger only on the main one).
- **Multistreaming.** Any number of extra destinations, each with its own canvas (main or
  vertical), output resolution, encoder, bitrate and audio track.
  - Start Streaming starts all of them (the main server can be left empty to stream only to these).
  - Each reconnects independently (10 attempts), and per-destination status is exposed.
- **TikTok LIVE preset** (Settings → Stream → "＋ TikTok LIVE (vertical)"): vertical canvas (turned on
  if needed), 1080×1920, CBR H.264 at 6000 kbps with no B-frames and 2 s keyframes. It uses the best
  encoder that passed the test on this PC.
- **Per-session keys.** TikTok issues a new server URL and key for each LIVE. Destinations marked
  "ask each time" open a **Go live** prompt that explains where to find them. The values are used for
  that session only and never saved, and streaming refuses to start without them.
- **Vertical replay clips.** With the vertical canvas on, the replay buffer can also keep a 9:16
  buffer, so Save Replay writes a second "(vertical)" clip ready to post (MP4 is now the default
  replay format).
- **Alert tools** such as TikFinity connect through the obs-websocket-compatible server (priority 7)
  and show overlays through the browser source (priority 6). No unofficial TikTok connection is
  built into Ferrous.

**Verified**
- `vertical_destination_with_session_key`, with a local FFmpeg RTMP listener standing in for the
  platform:
  - The main server is empty and a TikTok destination is set to "ask each time" on a 360×640
    vertical canvas.
  - Starting without the session key is refused. Starting with the key goes live.
  - The vertical preview is portrait and letterboxed (black at the top).
  - The destination reports live, and the received stream is exactly 360×640.
- GUI screenshots: the vertical pane next to the main preview, and the Go live prompt.

---

## Added: toggleable docks, Stats dock, Performance Monitor: done

**Built**
- **Every dock is toggleable** from **View → Docks**: Scenes, Sources, Controls, Audio Mixer,
  Properties, Stats and Performance Monitor.
  - Each one can be shown, hidden, or **floated** as its own movable, resizable window.
  - Empty side panels collapse. Stats and Performance sit in a resizable bottom panel, side by side.
  - Visibility and float state are saved per profile, and **Reset dock layout** restores the
    defaults.
- **Stats dock**, expanded beyond OBS's. **⚙ Choose stats** has a checkbox for every stat, saved
  per profile:
  - **Rendering:** FPS against target, average frame time against the frame budget, worst frame per
    second, frames missed, which compositor, and GPU compositing time.
  - **System:** Ferrous CPU (of all cores and of one core), Ferrous RAM, system CPU, system RAM, GPU
    usage and VRAM.
  - **Storage:** free space on the recordings drive, and recording time left at the current bitrate.
  - **Outputs table:** status, time, bitrate, encoder-skipped frames (%), and encoder speed for the
    stream, every extra destination, recording and replay buffer.
  - **Audio:** buffer depth per mixer channel.
  - **Network:** Ferrous Link outputs (receivers, Mbps, JPEG quality, drops) and remote-API clients.
  - Values are colour-coded for warning and critical levels.
- **Performance Monitor dock**, per source, with smoothed readouts and 60-second graphs:
  - **Capture + filters** and **compositing** milliseconds per frame, measured directly in the
    render loop and smoothed.
  - The source's **helper process** (FFmpeg decoder, headless browser): CPU, GPU and RAM.
  - **GPU:** the compositing pass is timed on the GPU with timestamp queries and shared across
    sources by covered area (shown as "est."). On the CPU compositor this reads "CPU path".
  - Rows for every encoder process (stream, recording, replay, destinations), Ferrous's total CPU and
    the system GPU, each with graphs.
  - Sort by cost and a current-scene-only filter.
  - The dock states how GPU attribution works, and that Windows screen capture's own GPU work isn't
    split per source.
- **New `ferrous-sysmon` crate:** system, Ferrous and per-process CPU and RAM via sysinfo, sampled at
  1 Hz. On Windows, GPU utilisation and dedicated VRAM, system-wide and per process, come from the
  PDH "GPU Engine" and "GPU Process Memory" counters that Task Manager uses (busiest engine type,
  summed per process).

**Verified**
- `per_source_performance_is_measured` (live engine):
  - The test pattern source reports capture and compositing cost.
  - The media source reports its FFmpeg process, which is sampled (about 2% CPU, 58 MB).
- `samples_own_process`: Ferrous's own CPU (during a busy loop), memory and disk space are read.
- `gpu_instance_parsing_and_aggregation`: Task Manager-style maths (busiest engine; per-process
  maximum over engine types).
- GPU timestamp queries work on a real Vulkan adapter (0.53 ms pass measured).
- GUI screenshots: the Stats and Performance docks live (with graphs), and the View → Docks menu
  with float toggles.

**Windows-untested:** the PDH GPU counters. Linux has no equivalent here, so GPU shows "n/a".

---

## Added: first-run setup benchmark, ingest ranking, layout persistence: done

**Built**
- **Setup & Benchmark** (`crates/ferrous-bench`, `app/src/setup.rs`) opens automatically on first
  launch, and later from Tools → Setup & Benchmark.
  - **Encoders:** a real timed FFmpeg encode with the best hardware H.264, the best hardware
    HEVC/AV1, and x264, at each candidate (1440p60, 1080p60/30, 720p60/30, up to your display
    size). Each run reports the frame rate actually sustained, and a setting counts as real time
    only with 10% headroom.
  - **Compositor:** renders a busy 3-layer scene with changing content at each resolution, on the
    compositor you'll use.
  - **Upload:** an 8-second timed upload of incompressible data to Cloudflare's public speed-test
    endpoint.
  - **Ingest servers:**
    - **Twitch:** fetches Twitch's public ingest list and ranks every server by median TCP connect
      latency and jitter. With a stream key, it runs Twitch's bandwidth-test mode (`?bandwidthtest=true`,
      which doesn't go live) on the 3 closest and re-ranks by sustained throughput.
    - **YouTube:** tests primary and backup. The backup is never auto-selected, because it exists
      for redundancy.
    - **Custom:** ranks any list of RTMP/SRT URLs.
    - **TikTok:** issues one server per session, so the wizard explains there's nothing to rank.
  - **Recommendations:** separate **streaming** and **recording** recommendations. Each walks down
    from the best setting until the chosen encoder *and* the compositor (under 60% of the frame
    budget) keep up, and lists the measured reasons.
  - **Apply:** apply streaming, recording, or both; choose any ranked ingest or **Use the fastest**.
    Recording can now run at a different resolution from the stream (new `record.output_size`), so
    streaming at 1080p and recording at native resolution works.
- **Layout persistence:** window size and position, floating dock positions and sizes, and
  side and bottom panel sizes are saved by eframe's persistence (`app.ron` in the user data folder,
  auto-saved every 10 s and on exit). Dock visibility is saved in the profile.

**Verified**
- `bench_encoder` and `bench_compositor` on real hardware (x264 640×360: 275 fps; CPU compositor
  timed).
- `parse_ffmpeg_speed`.
- `upload_bench_against_local_server`: a chunked upload measured against a local HTTP sink.
- `parses_twitch_list` against the documented response format.
- `ranks_by_latency_and_never_picks_backup`: a live server, a closed port, and a backup. The live one
  wins, and the closed one reports an error.
- `stream_test_measures_throughput`: a 3 Mbps CBR push to a local RTMP listener measures 3000 kbps.
- `recommendation_respects_measured_capacity`:
  - NVENC H.264 fails 1440p60, so streaming is 1080p60.
  - Recording uses HEVC at 1440p60.
- `slow_compositor_lowers_resolution`: 14 ms at 1080p means 1080p30, not 60.
- **GUI run on a fresh profile:** setup opens automatically, and "Just recording" benchmarks 4
  configurations. The VM's slow compositor correctly brings the recommendation down to 720p30.
  `app.ron` contains the window geometry, floating areas and panel rectangles.

**Can't run here:** the real upload test and Twitch ingest fetch, because this host has no general
internet access. Both are covered by local-server tests of the same code paths.

## Added: modular docking with snap-in-place: done

Every card is now its own dock: **Preview**, **Vertical Canvas**, **Scenes**, **Sources**,
**Controls**, **Audio Mixer**, **Properties**, **Stats** and **Performance Monitor**. The fixed
left/right/bottom panels are gone; the main window is one dock area (`app/src/layout.rs`, built on
`egui_stack` 0.25, the maintained continuation of `egui_dock`).

- **Move:** drag any dock by its tab.
- **Snap:** while dragging, the region the dock will take lights up in the Ferrous accent colour:
  - near an edge of a panel (outer 30%) → the panel splits and the dock takes that half (left,
    right, above, below);
  - over the middle of a panel or its tab strip → it joins that panel as a tab, at the pointer's
    position in the strip.
  - **Snap guides** (View menu) switch between *Zones* (above) and *Compass*, a Visual Studio-style
    set of five drop buttons.
- **Resize:** drag the gaps between docks; they highlight on hover and while dragging.
- **Float:** drag a tab out, or use *float* in View → Docks. Floating docks are ordinary windows that
  can hold several tabs and can be dragged back in and snapped.
- **Close/reopen:** the × on a tab or the View → Docks checkbox. A reopened dock goes back into the
  panel it was closed from if that panel still exists; otherwise it opens as a new column (a new row
  for Stats/Performance; beside the preview for the vertical canvas). The preview can be moved but
  not closed.
- **Lock layout** (View menu): no dragging or closing.
- **Presets:** *Ferrous* (default), *Classic* (OBS-style row of docks below the preview), *Analytics*
  (Stats and Performance under the preview), *Vertical / TikTok* (9:16 canvas beside the preview).
- **Saved layouts:** save the current arrangement under a name, recall or delete it.
- **Persistence:** the whole tree (splits, sizes, tabs, floating windows) is saved in the profile
  (`ui.layout`, as RON because panels not yet laid out have infinite rects that JSON can't hold) and
  restored on start. Each profile has its own layout. Layouts from earlier versions are migrated:
  their show/float switches are applied to the default layout.
- Card titles inside docks are dropped (the tab names the dock); the Properties tab shows the
  source type and the Vertical tab the canvas size. The vertical dock offers a one-click
  *Turn on 1080×1920* when the vertical canvas is off.

**Verified**
- Unit tests (`layout::tests`, 7): presets contain every expected dock once; layout round-trips
  through settings including a floating window; close-and-reopen returns to the same panel; float
  and dock back; preview can't be closed and is restored if missing; legacy switches honoured;
  a corrupt saved layout falls back to the default.
- GUI under Xvfb, driven with real mouse drags (screenshots 12–19): edge snap with zone preview,
  drop result, tabbing two docks, floating Stats then snapping it back into the left column,
  Compass guides, View menu, Classic and Vertical presets, enabling the vertical canvas from its
  dock. The layout survived a restart unchanged.

## README to-do list, plus the animated mixer: done

Worked through the README's "What's next" list in order, plus the request for OBS-style animated
mixer sliders.

**New: Windows type-checking here.** The Rust standard library's source was fetched (sparse
checkout of `rust-lang/rust` at the toolchain's exact commit), so this Linux host can now run
`cargo check -Zbuild-std --target x86_64-pc-windows-gnu --workspace --all-targets`. Before, the
Windows-only code was only checked by CI. The whole workspace passes, and the camera DLL even
cross-links with MinGW, with its four COM exports in place. This caught three Windows-only bugs
that would otherwise have reached CI. "Windows-untested" below now means type-checked but not run.

### Audio mixer: OBS-style animated meters and faders (`app/src/mixer.rs`)
- **Meters:** stereo bars on a -60..0 dBFS scale with OBS's green/yellow/red zones (-20 and -9 dB),
  and a dB scale under them.
  - Peaks rise instantly and fall at OBS's "fast" rate, 20.53 dB/s.
  - The brighter inner section is RMS ("magnitude") with 300 ms integration.
  - A peak-hold line waits 1.5 s, then falls.
  - A clip light latches for 2 s and pulses.
  - Muting fades the meter to grey.
- **Levels:** the mixer thread accumulates per-side peak and sum of squares between UI frames
  (`LevelTap`), so a 60 Hz UI never misses a peak from the 100 Hz mixer.
- **Fader:** uses OBS's cubic curve, scaled to +6 dB, so unity sits about 79% along, with a 0 dB
  notch.
  - The handle glides (70 ms) to values set elsewhere (hotkeys, remote API, reset).
  - It grows under the pointer.
  - Drag, Ctrl-drag for fine control, scroll for 0.5 dB steps, double-click for 0 dB.
- **Layout:** right-click a strip for mute, reset, filters, or switching to OBS's **vertical
  layout** (strips side by side).
- **Persistence:** fader and mute now persist, per source in the scene collection and for
  desktop/mic in the profile, from any origin (mixer, hotkey or remote API). Earlier, source
  volumes reset on restart. OBS imports bring `volume` and `muted` along.

### Rotation in transforms
- `Transform.rotation`: degrees clockwise about the box's centre.
- **CPU compositor:** inverse-maps every pixel in the rotated bounds, samples bilinearly, and
  antialiases edges by pixel coverage.
- **GPU compositor:** rotates the quad in the vertex shader. Rotated quads grow by a pixel, and the
  fragment shader computes the same coverage. Unrotated output is unchanged, and still matches the
  CPU path exactly.
- **Canvas:** hit testing, outline and resize handle all follow the rotation. A **rotate knob**
  above the box rotates with 3° detents at right angles; Shift snaps to 15°.
- **Menus and import:**
  - The Properties panel has a rotation field and ±90° buttons.
  - Edit → Transform has rotate 90° CW/CCW, 180°, reset, fit and centre. Fit to screen fits the
    rotated bounds.
  - OBS import converts OBS's rotation, which pivots on the item's position, to centre rotation
    (no longer reported as unsupported).
- **Verified:** corner, bounds, contains and local round trips; OBS pivot conversion; a 90° bar;
  45° edges partly covered; GPU matches CPU inside the edges (≤ 8 levels); dragging the knob in the
  GUI (screenshot 22).

### Luma wipes
- New `Luma` transition (OBS's semantics: progress × (1 + softness), blend band = softness, invert).
- **27 built-in wipes generated procedurally:** OBS's names (linear, barn door, blinds, box,
  iris, square, circles, clock, fan, burst, spiral, checkerboard, zigzag, sinus9, cloud, plus
  dissolve). Each is generated at the canvas size and cached, so nothing has to ship as image
  files.
- **Custom wipe images** (PNG/JPG/BMP/WebP) are scaled to the canvas.
- **Picker:** a grid of thumbnails, plus softness and invert.
- **OBS import** maps `wipe_transition` (built-in names, absolute custom paths), along with swipe,
  slide, fade-to-colour and stinger, and their settings. Earlier, every OBS transition other than
  Cut became Fade.
- **Verified:** every wipe starts on A, ends on B and is 20–80% done at the midpoint; direction
  and invert; softness width; a wipe from an image file; the OBS import mapping. A contact sheet
  rendered with the real code is screenshot 24.

### GPU encoders and the encode path
- **New vendor-neutral GPU encoders:** `h264/hevc/av1_d3d12va` (DirectX 12 Video, FFmpeg 7.1–8.1)
  and `h264/hevc/av1_vulkan` (Vulkan Video).
  - FFmpeg gets a hardware device (`-init_hw_device`) and an upload step (`hwupload`), and the
    capability probe tests them the same way.
  - Auto-config ranks them after NVENC/AMF/QSV and before the CPU. They're the only hardware
    option on, for example, Snapdragon laptops.
- **Encoder-input conversion in Ferrous** (`ferrous-output/src/convert.rs`): the output thread scales
  the canvas and converts it to NV12 (hardware) or I420 (software).
  - Uses BT.709 limited range, a separable triangle filter widened for downscales, and all cores.
  - The pipe to FFmpeg then carries 1.5 bytes per pixel instead of 4. A 4K60 canvas drops from
    2.0 GB/s to 0.75 GB/s, which matters because a Windows pipe tops out around there.
  - **Auto** (default) uses it above 1080p60 or on 8+ core CPUs; Settings → Video can force either
    way.
- **Verified:**
  - Reference colours within 1 code value.
  - NV12 and I420 carry identical samples.
  - Downscaled checkerboards average to grey.
  - End to end through FFmpeg, an Ferrous-converted recording decodes to 34.7 dB PSNR against
    FFmpeg's Lanczos path.
  - Speed on this 2-core VM: 1080p 4.5 ms per frame, 4K 24 ms, 4K→1080p 38 ms. FFmpeg's
    single-threaded SIMD swscale takes about 2.8 ms, 12.8 ms and 17.8 ms of CPU for the same jobs.
    That's why Auto only switches on where the pipe, not the CPU, is the limit.
- **Deferred: true zero-copy** (the canvas texture handed to NVENC/AMF/QSV/D3D12 without CPU
  readback). FFmpeg runs as a separate process, so frames must cross in system memory. Zero-copy
  needs an in-process encoder (libavcodec linked in, or the vendor SDKs) sharing the wgpu device's
  D3D12 resource, and a Windows GPU to build it against.

### VST3 hosting (`crates/ferrous-vst3`)
- **Lifecycle:** loads `.vst3` bundles (or legacy single files) from the standard folders. It
  creates the component, processor and edit controller and connects them. It transfers state,
  negotiates stereo (falling back to mono), sets up 48 kHz 32-bit processing and activates.
- **Processing:** runs on the mixer's 480-frame blocks; longer buffers are split.
- **Host side:** application context, messages and attribute lists, memory streams, parameter
  change queues, and a component handler that receives edits from the plugin's own editor.
- **Parameters:** Ferrous shows a generic editor: sliders, toggles and stepped values, with the
  plugin's own value text and a search box for long lists.
- **State** (component and controller) is saved with the filter and restored on load. Pending
  parameter changes are flushed with a zero-sample block first, as the VST3 API provides.
- **The plugin's own editor** opens in a Win32 window on its own thread, with resize support
  (Windows-untested).
- **Scanning and the filter chain:**
  - Scanning runs each bundle in a helper process (`ferrous --scan-vst3`, 20 s timeout) and
    is cached, so a crashing plugin can't take Ferrous down.
  - A filter chain now keeps running instances when other filters change, or when only a VST3's
    saved state changes. Before, any edit restarted every filter.
- **Test fixture:** `plugins/vst3-test-gain`, the vst3-rs example plugin (MIT/Apache) extended with
  a second parameter and state.
- **Verified:**
  - Scan, then load, then process (unity, then -6 dB from a host change, phase invert, odd block
    sizes).
  - State into a fresh instance, for both processor and controller.
  - The chain reuses a live instance and restores from saved config.
  - In the GUI: added from the menu, gain moved, meter dropped (screenshot 25).

### Virtual camera (Windows 11)
- **`ferrous-vcam`:** a seqlock'd, triple-buffered shared-memory frame transport (1080p30 NV12), plus
  camera control (`MFCreateVirtualCamera` with a session lifetime, and regsvr32 install via UAC).
- **`ferrous-vcam-source`:** the camera itself, a Media Foundation source DLL that Windows 11's
  Frame Server loads.
  - Built on the windows-rs `implement` macro: an activator (`IMFActivate`), the media source
    (`IMFMediaSourceEx`, `IMFGetService`, `IKsControl`) and a video stream (`IMFMediaStream2`,
    `IKsControl`), following Microsoft's VCamSample.
  - The DLL creates the `Global\` shared region with an Everyone/low-integrity DACL, because only
    a service may create global objects. Ferrous opens it once an app starts the camera, and retries
    until then.
  - An idle card shows while Ferrous isn't sending.
- **Engine and UI:** the engine converts program frames to 1080p NV12 on a worker thread at 30 fps.
  The UI adds **Start/Stop Virtual Camera** in Controls (showing "in use" when an app has it open)
  and **Tools → Install Virtual Camera**. CI bundles `ferrous_vcam.dll`.
- **Verified:**
  - Transport: newest frame wins, and no torn frames under a concurrent writer.
  - End to end on Linux with a file-backed region standing in for the camera: it opens late, Ferrous
    connects, and red arrives as BT.709 Y 63 / U 102 / V 240.
  - The DLL cross-compiles for Windows with the right exports.
  - **Windows-untested:** the Frame Server loading the DLL and apps seeing the camera.

### OBS plugin bridge (`crates/ferrous-obs`, `tools/obs-host`)
- **Built as designed, for sources:** `ferrous-obs-host` loads the real libobs from the user's OBS
  install at run time.
  - Its structs are declared to match libobs 30–32, checked against the libobs 30 headers; other
    major versions are refused.
  - It starts libobs headless and loads the plugins, then runs one plugin source.
  - It talks JSON over stdin/stdout: list types, create, properties, update, button click.
  - It streams video (BGRA) and audio (48 kHz float) over a loopback socket.
- **Video with alpha:** OBS's canvas output is opaque, so the host instead renders the source
  alone onto a transparent texture in libobs's render callback (`gs_texrender`). It reads that
  back one frame behind through a staging surface, and un-premultiplies. Text and overlays keep
  their transparency.
- **UI-only plugins** (docks, menus) abort without OBS's main window. Plugins that reference
  `obs_frontend_get_main_window` are skipped. Every other plugin is first loaded, including
  post-load, in a throwaway child process, and the results are cached.
- **In Ferrous:**
  - **Add Source → OBS plugins** lists the installed types (deprecated versions hidden).
  - Properties are a native form built from the plugin's own `obs_properties`: numbers, sliders,
    text, paths, lists, colours, fonts, groups, buttons.
  - Edits reach the running plugin without restarting it, through a new `Source::update` hook.
  - Hosts start in the background, so the render loop never waits.
  - The remote API reports the real OBS kind. **OBS scene imports now bring third-party plugin
    sources across as OBS plugin sources** with their settings, instead of skipping them.
- **Verified against real libobs 30.0.2 on this host** (Ubuntu's OBS, OpenGL on llvmpipe):
  - All 15 source types and 29 filter types list.
  - The 4 UI plugins are skipped.
  - OBS's Color Source shows red in Ferrous's preview, then blue after a live settings change with
    the same host process (`obs_plugin_e2e`).
  - In the GUI, OBS's FreeType text source renders with a transparent background over Ferrous's
    scene (screenshots 26 and 27).
- **Windows-untested:** the same host on `obs.dll` with D3D11.
- **Not built yet: OBS plugin filters** through the bridge. They need a frame-injector source type
  registered in the host. Ferrous's own filters, VST3 and native plugins cover audio and video
  filtering meanwhile.

## Optimization and dead-code pass: done

Measured on the 2-core Linux VM: dev profile (optimized), app under Xvfb with llvmpipe (software
GL), so the UI's GPU cost is exaggerated compared with a real GPU. CPU is the share of one core.

| Scenario | Before | After |
|---|---|---|
| Idle app, nothing visible on canvas: whole process | ~173% | ~46% |
| Idle: render thread | ~44% | ~0.2% |
| Static scene (colour source): render thread | ~44% | ~0.2% |
| Live 1080p test pattern: render thread | ~94% | ~32% |
| UI repaints, static scene | 60 fps (fixed timer) | ~9 fps (mixer's idle meter rate) |
| UI repaints, live scene | 21 fps (starved) | 29 fps (full preview rate) |
| CPU compositor, 1 opaque full-canvas layer | 3.67 ms | 0.53 ms |
| CPU compositor, full layer + picture-in-picture | 4.22 ms | 1.46 ms |
| CPU compositor, 640x360 scaled to 1080p | ~9.0 ms | ~8.2 ms |

Compositor output is byte-identical before and after (checksum over all four cases). The
CPU-vs-GPU parity tests still pass.

### Runtime waste removed

- **Composition memo** (`Renderer`). When every layer has the same frame buffer and the same
  transform as a recent composition, its output is returned as-is. Static scenes then cost
  nothing per tick: no redraw, and no blocking GPU readback on the GPU path. A live scene
  replaces its own memo entry rather than piling up stale frames, so memory stays bounded.
  Nested scenes are memoised too.
- **Unchanged buffers skip downstream work.** The UI previews (program, vertical, studio), the
  virtual camera's NV12 conversion, and each output's BGRA→YUV conversion all compare the
  frame's buffer pointer with the last one, and reuse their result when it hasn't changed.
- **Filter-chain memo.** A chain with no time-dependent filters (no scroll, no plugin filters)
  over an unchanged input returns its last result instead of re-filtering every pixel.
- **CPU compositor fast paths.**
  - An opaque, unscaled, full-canvas bottom layer becomes the canvas directly, passed through
    when it's the only layer, copied otherwise. This replaces fill-then-overdraw.
  - Unscaled opaque rows are copied rather than blended.
  - Bilinear sampling does one bounds check per pixel instead of one per channel.
  - Transparent canvases skip the redundant background fill.
- **GPU readback** appends rows into a fresh buffer instead of zero-filling 8 MB and then
  overwriting it.
- **Scenes are shared by `Arc`.** Previously the render loop deep-cloned the whole scene
  collection every frame, and the program scene a second time. It now copies a pointer, and the
  engine swaps in a new `Arc` only when the UI's scenes actually change. Sources are diffed
  against the scenes only on change, plus a 250 ms pass for dead or failed sources. That also
  stops every source's audio-filter lock being taken 60 times a second.
- **UI repaint on demand.**
  - The engine wakes the UI when it publishes a new preview.
  - Global hotkeys wake it through their own channel.
  - The fixed 60 fps timer is now a 250 ms tick for clocks and status text.
  - The mixer's animation is capped at 60 fps; it was unthrottled.
  - Previews are opaque, so they're uploaded with the premultiplied constructor, skipping a
    per-pixel alpha conversion.
- **Audio mixer** only mixes and clamps the output tracks that someone subscribes to (track 1
  always, for the master meters), not all six, every 10 ms.
- **VST3.**
  - One parameter-changes COM object is reused and cleared each block, instead of a new one
    allocated on the audio thread every block.
  - Bus channel counts are queried once, instead of a `getBusArrangement` COM call per bus per
    block.

### Dead code and hygiene

- **Removed:**
  - Never-called functions: `Transform::fit_width`, `ferrous_render::layer_rect`,
    `layout::surface_of`, `AudioEngine::subscribe`/`set_monitor_sink`, and the output stats'
    `recent_log`/`convert_ms`/`record_convert`. That also drops their per-frame timing and the
    log ring buffer, now a single last line.
  - The unread `AudioEngine::monitor` field and the unused `State::Failed` payload.
  - Six unused dependencies (cargo-machete, then checked by hand): `log` and `serde_json` from
    ferrous-vst3, `log` from ferrous-vcam and ferrous-bench, `log` and `serde` from ferrous-encode.
- **Clippy:** clean on Linux (`--all-targets`) and on the Windows target. The one exception is a
  `thread_local` lint that is a false positive, because the initialiser is already `const`.
- **`ferrous-vcam-source`'s library is now `ferrous_vcam_source`.** It previously shared the
  `ferrous_vcam` output name with the ferrous-vcam crate. The CI renames the DLL to `ferrous_vcam.dll`
  when packaging.
- **New: Tools → Uninstall Virtual Camera… (Windows).** It unregisters the camera's COM server.

## Added: custom browser docks, Ferrous Link discovery fixes, UI fixes: done

**Custom browser docks** (View → Docks → Custom Browser Docks…), Ferrous's version of OBS's
feature of the same name.
- **What they are:** a named dock showing a live, interactive web page, such as Twitch or
  YouTube chat, the Twitch activity feed, or StreamElements/Streamlabs docks. Presets fill in
  the common URLs.
- **They behave like built-in docks:** snap, tab, float, close and reopen from View → Docks,
  and they're saved in the layout. Each has a stable id, so renaming a dock or changing its
  URL keeps its place.
- **Windows:**
  - Each dock is a WebView2 child window (via `wry`) placed over the dock's rect every frame.
  - Pages hide whenever an egui layer is on top of them: menus, combo boxes, dialogs,
    floating docks, and the drop guides while dragging. Native windows always draw above egui,
    so this is what keeps those visible. `webdock::covered` is unit-tested.
  - Inactive tabs keep their page, hidden, so chat history and sign-ins survive.
  - The profile lives in `%APPDATA%\Ferrous\webview`.
  - Pop-ups open in the normal browser.
- **Packaging:**
  - The exe now imports `WebView2Loader.dll`, shipped next to it.
  - It also embeds an application manifest: Common Controls v6 (needed by WebView2 hosting),
    Windows 10/11 compatibility, and long paths.
- **Other platforms:** the dock shows the URL with an "Open in browser" button.

**Ferrous Link discovery**
- **Beacons:** they now go out on every network adapter, as multicast plus a subnet broadcast.
  Previously Windows used only its default adapter, which a VPN or a Hyper-V/WSL/VMware adapter
  often is. The receiver joins the group on every adapter, rechecking every 10 s.
- **Addresses:**
  - A sender's last address is remembered, so a saved link reconnects by name.
  - A display name ("Gaming PC") is no longer looked up as a hostname.
  - "Connection refused" and "unreachable" now come with advice.
- **Settings:** Settings → Ferrous Link lists, for each running output, this PC's addresses with
  the real port, adapter names, and virtual adapters marked. Click an address to copy it.

**UI fixes**
- **Missing glyphs:** five characters the bundled fonts lack drew as boxes. These were the
  fullwidth ＋/－ on the add/remove buttons, 🗔, 🧩 and 🧱. Every non-ASCII character in the UI
  was checked against the fonts.
- **Replay buttons:** they share the Controls dock's width, or stack when it's narrow, instead
  of overflowing.
- **Mixer:** channel names truncate in narrow mixers instead of being overprinted by
  "no device".
- **Windows log file:** release builds log to `%APPDATA%\Ferrous\ferrous.log`,
  because there's no console.

## Ferrous Link performance pass: done

The symptoms were that it struggled to hold 60 fps, latency built up, and it disconnected at
higher settings. Measured with `cargo run --release -p ferrous-link --example link_bench`: 1080p60,
textured, noisy, moving frames (harder to compress than games), sender and receiver over
loopback sharing this VM's 2 cores. On two real PCs each side gets its own cores.

| Codec | Before | After |
|---|---|---|
| JPEG q85 | 19 fps, ~354 ms latency | 38 fps, ~58 ms |
| JPEG q95 | 16 fps, ~550 ms | 35 fps, ~62 ms |
| JPEG q85, 720p60 | n/a | 60 fps, ~11 ms |
| Lossless | 53 fps | 59 fps |
| H.264 (x264) 20 Mbps | 3.5 fps, **4 disconnects** in 8 s | encoder-bound (≈42 fps on 2 cores), 0 disconnects |
| H.264 (x264) 50 Mbps | 0 fps, **4 disconnects** | encoder-bound (≈29 fps on 2 cores), 0 disconnects |
| Static scene, JPEG 1080p60 | ~330 Mbps | 60 fps at 1.1 Mbps |

JPEG per frame at 1080p (`--example codec_stages`, 2 cores): encode went from 31.5 to 13.4 ms.

**Fixes**
- **Disconnects:** each receiver had a 6-message queue, and a full queue disconnected
  hardware-codec receivers. A high-bitrate keyframe is more than 6 network chunks. Ordered
  traffic (stream, audio, pongs) now has a 48 MB byte budget; only a receiver that has stopped
  reading entirely is dropped.
- **Latency:** video now goes through a one-frame slot per receiver. A new frame replaces one
  that hasn't been sent, so a receiver that falls behind gets the newest picture instead of a
  backlog. The receiver does the same before decoding.
- **Receiver threading:** the receiver reads the socket on one thread and decodes on another.
  It used to stop reading while decoding, which the sender saw as a slow receiver.
- **JPEG codec:**
  - Encoding uses a SIMD encoder (`jpeg-encoder`, AVX2) straight from BGRA. It used to go
    through the `image` crate, plus a per-pixel BGRA→RGB copy.
  - Decoding uses `zune-jpeg` directly into each strip's rows of the output frame.
  - Strips: one per core, at least 8, aligned to the 16-row MCU.
  - Chroma is 4:2:0, the same as the stream it ends up in.
- **Lossless:**
  - XOR and LZ4 now run in 16 parallel chunks.
  - A receiver that misses a delta is resynced with a keyframe. Before, it showed corruption
    for up to 120 frames.
- **Repeats:** an unchanged picture (a static or memoised scene) is sent as a 9-byte `REPEAT`
  instead of being re-encoded and re-sent. Newly joined receivers always get a full frame, and
  a repeat never displaces a pending frame.
- **Sockets:**
  - 4 MB send and receive buffers.
  - Each message goes out as one buffered write; before, it was a separate 4-byte packet per
    message with no-delay on.
  - Plaintext bodies are written without a copy.
- **H.264 receiver:** `-fps_mode passthrough`, so FFmpeg no longer invents duplicate frames
  (it reported 77 fps from a 60 fps link, wasting receiver CPU).
- **Settings:** each codec shows a bandwidth guide.
- **Protocol version 2** (chunked lossless and `REPEAT`). Both PCs need this build; a mismatch
  says so clearly.

**Tests:** `static_scene_repeats_and_late_joiners_get_the_picture` (both codecs; lossless exact).
The adaptive-quality test now uses fresh frames, as live capture does.

## Smooth preview, and a preview on/off switch: done

**Why it was choppy** (measured with `cargo run --release -p ferrous-engine --example preview_cadence`,
moving 1080p test pattern):
- **30 fps cap:** the preview was capped at 30 fps, so a 60 fps canvas showed every other frame.
- **Timer throttle:** the cap was a timer, "at least 33 ms since the last preview". Against a
  33.3 ms frame period, any frame that came in a little early was skipped, leaving 50–68 ms holes.
- **Nearest-neighbour downscale:** fine detail shimmered as it moved.

| Canvas | Before | After |
|---|---|---|
| 60 fps | 28 fps preview, gaps 35 ms (sd 5.1), max 50 ms | **59.8 fps**, 16.7 ms (sd 1.1), 0% uneven |
| 30 fps | 25 fps, gaps 39.5 ms (sd 12.8), max 68 ms, 19% uneven | **29.8 fps**, 33.3 ms (sd 1.1), 0% uneven |

**Changes**
- **Engine cadence:** previews go out every N-th rendered frame, counted rather than timed.
  The default is every frame.
- **Size:** the preview is rendered at the pixel width it is shown at, as reported by the UI
  and rounded to 64 px, instead of a fixed 1280. A small dock costs less, and a large one is
  sharper.
- **Downscale:** box-filtered, averaging up to 4×4 samples per pixel, instead of
  nearest-neighbour.
- **No preview when nobody sees it:** while the window is minimised, or no preview dock is on
  screen, no preview is made.
- **Enable preview:**
  - In View → Docks and in a new right-click menu on the preview, as in OBS.
  - Off shows a placeholder with an "Enable preview" button. Streaming, recording and other
    outputs are unaffected.
  - On the live 1080p60 scene, the whole app went from about 175% to about 58% of a core
    (render thread about 72% → 24%).
- **Preview rate:** Match canvas, 30 or 15 fps. Lower rates use even frame steps.
- **Saved:** both settings are kept with the layout (`UiSettings::preview_enabled`,
  `preview_max_fps`).

**Test fix:** the VST3 host test built and copied the plugin from two parallel tests into
one path, so one test could load a half-copied library ("file too short"). The plugin is now
built once per test binary and moved into place only once it's fully copied.

## Sources list and right-click menu, OBS-style: done

- **Aligned rows:**
  - Each Sources row is laid out like OBS's: the name left-aligned, truncated if long, then the
    eye and lock toggles (and 📱 when the vertical canvas is on) in fixed 24 px slots on the
    right.
  - Before, the eye and lock were content-sized buttons before the name. Their glyphs differ
    in width (👁/◌, 🔒/🔓), so they shifted between rows and states, and the name was a
    centred button.
  - Hidden sources are dimmed; sources with errors show in the warning colour.
- **Right-click menu:** in the Sources list, or on the canvas, where it first selects the
  source under the pointer, as in OBS. It offers:
  - Properties and Filters.
  - Rename (F2) and Remove.
  - Order: Move Up/Down/to Top/to Bottom.
  - Transform: Reset, Fit, Stretch, Center to Screen.
  - Hide/Show and Lock/Unlock.
  - On the canvas, the preview options follow.
- **Properties window:** "Properties for '<name>'" holds the source's own settings and
  Opacity; position, size, crop and rotation are edited on the canvas (see below).
  The **Filters** window holds its video and audio filters. Double-click opens Properties,
  as in OBS; rename moves to the menu and F2.
- **Properties dock:**
  - Removed from every layout preset.
  - Closed once in existing saved layouts, by the one-time update `UiSettings::layout_rev = 1`.
  - Still available under View → Docks, and re-opening it sticks.
  - Both behaviours are unit-tested.

## Transform on the canvas instead of number fields: done

Properties no longer has Position, Scale, Crop or Rotation fields. As in OBS, the source itself
is edited on the canvas:
- **Move:** drag the source. It snaps to the canvas edges and centre; hold Alt for no snapping.
- **Resize, eight handles:**
  - Corners keep the aspect ratio; hold Shift for free.
  - Edges stretch one side.
  - The opposite side stays put, rotated sources included.
- **Crop:** hold Alt and drag any handle to crop that side, or drag outwards to uncrop. The
  picture stays in place.
- **Rotate:** with the knob above the top edge (Shift: 15° steps), or right-click → Transform
  → Rotate 90°.
- **Right-click → Transform:** Reset, Fit/Stretch/Center to Screen, Rotate 90° either way,
  Remove Crop.
- **Cursors:** they show what a handle will do (resize directions, or a crosshair while Alt is
  held).
- **Opacity** stays as a slider in Properties, since it has no canvas gesture.
- **Geometry:** `Transform::drag_handle` in ferrous-core, unit-tested for corners, edges, Shift,
  crop and uncrop clamping, and rotated boxes.
- **Fix:** canvas drags hit-test where the button went down, not where egui reports the drag
  start a few pixels later, so a quick grab of a handle no longer selects whatever is under it.

## Render pipeline: frame times and pacing: done

The render loop now records every frame's start-to-start interval, total work and a six-stage
breakdown (`Engine::frame_times()`, the last 600 frames). These are measured with
`cargo run --release -p ferrous-engine --example render_bench -- 10 cpu|gpu light|heavy`.
- **light:** 1080p60 canvas with a moving full-screen source, a scaled 640×360 overlay, text,
  and the preview on.
- **heavy:** light plus a 1080×1920 vertical canvas and a 720p JPEG Ferrous Link output with a
  receiver.

This VM has 2 cores, so "heavy" is overloaded here; a real PC has room to spare.

| Scenario | Before | After |
|---|---|---|
| CPU light: frame interval | 16.67 ms (sd 0.18, max 18.8) | 16.67 ms (**sd 0.06**, max 17.2) |
| CPU light: work per frame | mean 8.67, p99 14.4 ms | **mean 3.45, p99 6.2 ms** |
| CPU heavy: frame interval | 26.4 ms (sd 5.7, max 73) | **17.3 ms** (sd 4.1, max 41) |
| CPU heavy: late frames (>25 ms) / lagged in 10 s | 308 / 206 | **29 / 18** |
| GPU (llvmpipe, software) light: max frame | 179 ms | 31–92 ms (noisy: the rasterizer shares the 2 cores) |

**Changes**
- **Previews on their own thread:**
  - The render thread hands the frame over; a worker downscales it.
  - Each preview kind has a "newest wins" slot.
  - The worker wakes the UI.
  - This was the largest single cost: 3.7 ms per frame at 60 fps in "light", 12.7 ms in
    "heavy".
- **A compositor thread pool of its own:**
  - The render thread joins a dedicated rayon pool (`use_current_thread`).
  - Ferrous Link's JPEG encoder, filters and preview work used to queue on the same global pool,
    so a frame could wait mid-composite for unrelated work. This caused the 53 ms compose
    spikes under load.
- **Thread priority:** on Windows the render thread and its pool run at above-normal
  priority, so encoders, previews and background work yield to rendering.
- **Frame buffer pool:**
  - `ferrous_core::FramePool` recycles 8 MB frame buffers once every consumer has dropped them.
    It's used for compositor output (CPU path and GPU readback) and for nested scenes.
  - On Windows a fresh large allocation is new pages from the OS, faulted in and zeroed on
    first touch.
  - Tested: a recycled buffer never shows the previous frame, opaque or transparent.
- **GPU source textures are reused:** frames no longer on screen return their textures to a
  spare list, and new frames of the same size upload into one. Before, a texture was created
  and destroyed for every new frame of every live source.
- **Windows capture (WGC):** one copy per frame, row by row from the mapped texture into a
  recycled buffer. Before, it was a scratch copy for row padding, then `to_vec()` into a fresh
  allocation.
- **Checked and left alone:** Rust's `thread::sleep` on Windows already uses high-resolution
  waitable timers (Windows 10 1803+), so frame scheduling isn't limited by the 15.6 ms
  system tick.

## Crash reporting: done

- **The previous session's log is kept** as `%APPDATA%\Ferrous\ferrous.previous.log`.
  Before, each launch replaced the log, so a crash's log was gone as soon as the app was
  reopened.
- **Panic hook:** every internal error (Rust panic), on any thread, is written to the log and
  to `crash-<UTC time>.txt` beside it, with the thread, the message, the source location and a
  backtrace. If it's the UI thread (the app is closing), a dialog says so and gives the
  report's path. Before, release builds have no console, so a panic closed the window without
  a trace.
- **Ferrous Link handshake:** a receiver that hangs up mid-handshake (another Ferrous version on
  the other PC) is now explained in the log as a version mismatch, and logged once a minute
  per address instead of every 2 s.

## Ferrous Link 3: rebuilt on obs-teleport's design: done

The problem: the link didn't hold 60 fps on a wired network. The user's link was the Hardware
codec at 1440p60, which:
- piped 14.7 MB of BGRA per frame (about 885 MB/s) into FFmpeg;
- converted it with FFmpeg's single-threaded scaler before NVENC;
- decoded H.264 in software on the receiver;
- converted back with single-threaded `swscale`;
- piped another 885 MB/s back.

That's two single-threaded 1440p conversions per frame.

**Reference: obs-teleport.** It is JPEG only (libjpeg-turbo). It encodes each frame whole on
its own worker, with several frames in flight, and sends them in order. The receiver decodes on
parallel workers, reorders, and lets OBS's async-source timing play frames at their
timestamps. It reuses no code (GPL); the design is reimplemented here.

**JPEG codec (recommended on wired networks)**
- **Codec:** libjpeg-turbo 3.1, built statically from source with SIMD required, via the
  `turbojpeg` crate, cmake and nasm; it cross-compiles for windows-gnu. It goes straight from
  BGRA with 4:2:0 chroma, and decodes straight to BGRA into recycled buffers.
  - Per frame, on one core of this VM: 1080p encode 9.6 ms, decode 13.8 ms; 1440p encode
    17.3 ms, decode 24 ms (noisy test content; real footage is smaller and faster).
  - The previous encoder took 31 ms for 1440p on both cores.
- **Sender:**
  - A dispatcher hands whole frames to 2–8 encoder workers (half the cores).
  - An orderer broadcasts them by sequence number; REPEATs go through the orderer too.
  - Each receiver has a 3-frame ordered queue (about 50 ms), instead of the old one-frame
    "newest wins" slot, so a momentary hiccup no longer costs a frame.
- **Receiver:**
  - The socket thread only reads and decrypts.
  - 2–8 decode workers (one for lossless, whose deltas need order).
  - A presenter reorders results and gives each frame a due time: sender timestamp, plus the
    smallest transit seen in a sliding 2–4 s window, plus an adaptive jitter delay. The delay
    starts at one frame, grows half a frame when more than 1% (or 3) of frames in a second
    are late, shrinks 1 ms per second after 5 clean seconds, and is capped at 150 ms.
  - `latest_frame()` (once per render tick) shows the newest due frame. This is the OBS
    async-source model.
  - Latency now includes the jitter delay, so it reports capture to on-screen.

**Hardware codec (for Wi-Fi)**
- **Sender:** Ferrous converts and scales to NV12 on all cores (the recorder's converter), so the
  pipe carries 1.5 bytes per pixel instead of 4, with no FFmpeg input conversion. NVENC, QSV
  and AMF take NV12 directly.
- **Receiver:** `-hwaccel auto` (GPU decode where available) and NV12 output (2.6× less pipe
  traffic), converted to BGRA on all cores in Ferrous (BT.709 limited range, unit-tested against
  the encoder's converter).

**Protocol 3:** microsecond timestamps; whole-frame JPEG payloads. A version mismatch now says
which PC to update.

**Measured over loopback on this 2-core VM** (sender and receiver share the cores). The
benchmark (`--example link_bench`) now also counts how many 60 Hz "render ticks" on the
receiver showed a new picture.

| JPEG q85, 1080p60 | Before | After |
|---|---|---|
| Received | 38 fps | **59.7 fps** |
| Sender skips/drops | 22 / 0 per s | **0 / 0** |
| New picture per 60 Hz tick | not measured | 94% |
| Latency | ~58 ms | ~55 ms (now including the jitter buffer) |

1440p60 needs about 41 ms of CPU per frame for both ends together, more than 2 cores provide.
Two real PCs each run their own side. The Hardware path here is limited by software x264,
standing in for NVENC.

- **Packaging:** licence notices for libjpeg-turbo are in `licenses/`.
- **Dependencies:** `jpeg-encoder`, `zune-jpeg` and `image` were removed from ferrous-link.

## OBS-informed optimizations: done

Sources: OBS's knowledge base and forum guides, and libobs's `obs-video.c`
(the developer docs site wasn't reachable). Each item below is something OBS
does that Ferrous didn't.

- **GPU readback ring** (`ferrous-render/src/gpu.rs`). The compositor used to
  submit a frame and wait for the GPU to finish before reading it. Now two
  readback slots alternate: the frame submitted this tick is read next tick
  (OBS's staging-surface scheme), so the render thread never blocks on the
  GPU. Costs one frame of latency (16 ms at 60 fps, 7 ms at 144), and can be
  switched off in Settings > Video > GPU readback. Only the program output
  is pipelined; studio mode, transitions and Ferrous Link scene targets read
  back immediately. The memo records each result under the inputs it was
  actually drawn from, so static scenes still cost nothing.
- **GPU NV12 conversion.** After compositing, two small passes (luma, and
  chroma sampled at each 2x2 block's centre) write BT.709 limited-range NV12.
  `VideoFrame::nv12` carries it; the output thread and Ferrous Link's
  hardware path use it instead of converting on the CPU when the output is
  the canvas size. "Encoder input: Auto" now picks Ferrous conversion whenever
  the GPU provides NV12. Scaled outputs, I420 (x264) and the CPU renderer
  keep the CPU converter.
- **Sources that aren't shown stop.** Only the visible items of the program
  scene, the studio preview scene, a transition's outgoing scene, nested
  scenes and Ferrous Link targets run. Anything else stops after a 10 s grace
  period (so switching back is instant) and starts when shown. Right-click >
  "Keep running when hidden" exempts an item (`SceneItem::keep_running`).
- **Capture rate follows the canvas.** Windows capture asks for frames no
  faster than ~1.3x the canvas rate (`MinimumUpdateInterval`, Windows 11
  22H2+): a 144 Hz monitor no longer costs 144 copies a second for a 60 fps
  canvas. At 144 fps and above the limit changes nothing, so high refresh
  rates stay smooth. Not run on Windows yet.
- **GPU scheduling priority** (Settings > Video, off by default): the same
  `D3DKMTSetProcessSchedulingPriorityClass` call OBS makes (realtime when
  running as administrator, else high).
- Browser sources already default to 30 fps like OBS, and now sleep with the
  rest.

Tests: GPU NV12 against a reference conversion, pipelined ordering and
equality with the synchronous path, the renderer's memo with pipelining on,
which items count as shown, and the grace period.

## Post-delivery fixes (not yet in a build)
- Vertical-canvas right-click menu acts on the vertical layout; rename commits on Enter / cancels on Esc; resize keeps aspect on every handle (Shift = free stretch).
- Hover tooltips: `widgets::hint` table + `row_label` / `tip`, applied across Settings and the action buttons.
- Ferrous Link: hardware (MPEG-TS) streams now start receivers on PAT + PMT + keyframe (`ts.rs` scanner; `Client.stream_wait`), so switching encoders no longer leaves the receiver blank. Receiver decoder probes minimally and reconnects if bytes arrive but no picture does for 5 s. A restarted sender waits briefly for its previous port so receivers find it again. Test: `receiver_follows_encoder_switches`.
- Link sharpness: JPEG is now 4:4:4 (was 4:2:0), default quality 92; the hardware path uses VBR instead of CBR.

## Background removal and themes (not yet in a build)
- **Background Removal filter** (video filter, per source): PP-HumanSeg (Apache-2.0, OpenCV zoo) via `tract` in the new `ferrous-matte` crate; pure Rust, no extra DLLs. The model runs on its own thread (`ferrous-render/src/matte.rs`) on a 192x192 downscale at <= `max_fps` (default 20), with temporal smoothing; the filter itself only upsamples the mask and scales alpha (rayon), memoised per frame/mask. A static source isn't re-segmented. Tests: a real photo (skipped when /tmp/messi.jpg is absent), an empty frame, mask maths, worker lifecycle.
- **Themes** (`app/src/theme.rs`): constants became functions over a palette table (Ferrous, AMOLED Black, Neon Noir, Aurora Glass, Synthwave Horizon, Sakura Night, Nebula, Vapor Sunset, Thunderhead). Settings → Advanced → Appearance picks theme and glass level (Off / Light / Full) with live preview. Glass = translucent panels over a painted backdrop (glows, stars, grid, rain, dots), sheen and bright edge; gradient primary buttons. It is an approximation: the backdrop is soft by construction, there is no true per-panel blur.
- Start Streaming / Start Recording buttons are drawn by hand (centred, shrink to fit).
- **Living themes**: new **Rainfall** theme (and Thunderhead) have weather (`app/src/fx.rs`): rain streaks land on the dock panels (rectangles recorded each frame from the dock viewer), splash, and sometimes leave a bead that crawls down the glass with a wet trail (stop-and-go) and runs off the bottom as a drop. Thunderhead adds lightning flashes. The video preview gets splashes but no drips. Other themes drift their glows; Aurora/Nebula stars twinkle; Synthwave's grid scrolls; Sakura drops petals. Settings → Appearance → Animated backgrounds: Off / Reduced (30 fps, half the rain) / Full. Animation repaints continuously, so Off is fully static.

## Rename and optimization pass

- **Project renamed to Ferrous** (was Ember Studio). Crates are `ferrous-*`, the binary is `ferrous`, the config folder is `%APPDATA%\Ferrous`. An existing `%APPDATA%\EmberStudio` folder is moved over automatically on first start. Kept stable on purpose: the `ember` theme id, the `ember_cpu`/`ember_mem` stat ids, and the Link discovery field, so saved profiles and mixed-version Link senders keep working. The old `Ember` conversion-mode value still loads (serde alias). Plugin ABI constants are now `FERROUS_*`, so plugins must be rebuilt.
- **Realistic rain**: drops fall only above exposed docks, splash on the top edge, pool into beads that merge, creep to the side and drip off. Nothing is drawn over the canvas or other docks.
- **Optimization**: animation and weather simulation pause when the window is unfocused or minimized; per-source filter chains run in parallel; the GPU NV12 pass runs only when an encoder needs it; Link hardware encoding stops while no receiver is connected; theme sync does no per-frame allocation.
- Workspace clippy (`-D warnings`) and the full test suite pass.

## Source Clone

- New source type **Source Clone** (`SourceConfig::Clone { source }`): shows another item's live frame with its own position, crop and filters, without capturing again. Add it from the Sources "+" menu; pick the original (any scene) in Properties.
- Engine: `item_frame` resolves the original's newest raw frame; the original is kept running while a visible clone needs it, even from another scene. A clone of a clone, or of itself, shows nothing (no cycles). Audio is not duplicated.
- Test: `a_clone_shares_its_originals_picture_and_keeps_it_running`.

## Track Matte transitions (Nerd or Die style packs)

- New transition **Track Matte** (`TransitionKind::Matte { path, layout, invert }`): a video's brightness decides where the incoming scene shows (white = new, black = old). Layouts: matte only, picture | matte (side by side), picture over matte. The picture half, when present, is drawn on top. Runs for the transition's duration; until the first video frame arrives the outgoing scene is held.
- Works with matte packs such as Nerd or Die's free Matte pack and OBS track-matte stingers; OBS imports map `track_matte_enabled` (layout names matched loosely, best effort).
- No third-party transition files are bundled (Nerd or Die states no license terms).
- Not yet done: per-source show/hide transitions (OBS 27 "source visibility transitions").

## Add Source window and Game Capture

- **Add Source window** (`app/src/add_source.rs`), modelled on OBS 32.1's: a list of source types on the left (plus Plugins and OBS plugins), and on the right a "Create new" tile and tiles for sources of that type already in your scenes. "Add existing" adds one again as a live clone (nothing is captured twice). "Recently Created" page, optional name, "Make source visible" checkbox, Esc/Close. It replaces the old "+" menu.
- **Game Capture** (`SourceConfig::GameCapture { program, capture_cursor }`): finds the full-screen or borderless game in front (or a named program) and follows it across restarts. Uses Windows Graphics Capture at the canvas frame rate, with no code injected into the game, so anti-cheat is unaffected. A true injected hook (OBS-style) was deliberately not built. OBS `game_capture` sources now import as Game Capture.
- Windows target type-checks clean; behaviour not yet seen on a real game.

## Undo/redo, audio sync, per-scene transitions, projector and multiview

- **Undo/redo** (`app/src/history.rs`): snapshots of the scene collection taken once an edit settles (mouse released, text field left), so a drag or slider is one step. Ctrl+Z, Ctrl+Shift+Z / Ctrl+Y, and ↶ ↷ buttons in the Sources dock. 100 steps. Which scene is live isn't an edit. Loading another collection clears the history. Tests in `history.rs`.
- **Audio sync offset**: per mixer channel, 0 to 5000 ms (Audio properties window; sources, Desktop and Mic). `DelayLine` in `ferrous-audio` holds a channel back in 10 ms chunks before its filters. Saved per source (`audio_sync_ms`) and per device. OBS import maps `sync` (ns, positive only). Tests: `delay_tests`.
- **Per-scene transition**: right-click a scene, "Own transition". The scene going live brings its own transition (`Scene.transition`), shown with ⇄ in the list.
- **Program projector** (View menu): its own window; drag to another monitor, double-click for full screen, Esc leaves it. The preview keeps rendering while the main window is minimized if it's open.
- **Multiview** (View menu): every scene as a small live picture (engine renders one scene per 100 ms, only while open), program outlined red, studio preview green, click to switch. It starts the sources of scenes that aren't live while open.
- **HDR10 output, phase 1 (SDR sources → HDR10).** Per-output `hdr` toggle (Settings → Output → encoder section, with an SDR-white level, default 203 nits). Only for HEVC/AV1 encoders (not H.264, not Media Foundation HEVC). The CPU converter gained `YuvLayout::P010` (hardware) and `I420P10` (software): sRGB → linear → BT.709→BT.2020 primaries → SDR white at the chosen nits → PQ (ST 2084, table-driven) → 10-bit limited-range BT.2020 Y'CbCr. FFmpeg gets `p010le`/`yuv420p10le` input, bt2020/smpte2084/bt2020nc tags, and `-profile:v main10` on NVENC/QSV HEVC. HDR forces Ferrous-side conversion (FFmpeg's scaler can't do the mapping) and skips the GPU NV12 pass. Tests: PQ reference points, white/black/neutral-chroma codes for both layouts, scaled conversion, argument tags.
- Not done (HDR phases 2–3): true HDR capture (WGC float scRGB from HDR monitors), a float canvas through the compositor, HDR mastering metadata (MaxCLL/mastering display), and tone-mapped preview for SDR displays. Not verified on a real HDR player or GPU encoder yet.
- Checked: workspace clippy and 157 tests pass, Windows target type-checks. The two new windows haven't been seen running.

## Encoder quality pass
- NVENC: two-pass rate control (`-multipass qres`, `fullres` on p6/p7), H.264 High profile (FFmpeg defaults to Main), HEVC/AV1 reference B-frames (`-b_ref_mode middle` with 2+ B-frames), AV1 10-bit internal precision for 8-bit input (`-highbitdepth 1`), and for Quality/VBR a 20-frame lookahead with temporal AQ. CBR streaming stays lookahead-free for latency. `-tune uhq` deliberately not used (reported crashes at end of file).
- Quick Sync: adaptive I/B placement (+ `-b_strategy 1` with B-frames) for H.264/HEVC, H.264 High profile.
- AMF: H.264 High profile, VBAQ on H.264/HEVC.
- SVT-AV1: `tune=0` (visual-quality tune) in every rate mode.
- Not changed: x264/x265/libaom, D3D12, Vulkan, Media Foundation (already sensible or minimal knobs). AMF has no CRF-like mode in FFmpeg, so Quality stays constant-QP.
- Unverified on real GPUs: these are options FFmpeg documents, but an older FFmpeg build or GPU may reject one; use the custom-options box or tell me which encoder fails and I'll gate it.

## Recording presets and benchmark
- Settings → Recording gains a Preset chooser and a "Presets & benchmark…" window. Built-in presets (Max quality, Balanced, Light, Small files) are generated for the encoders that passed the test; your own are saved with the profile (`recording_presets`). A preset holds encoder, quality, container, audio and recording size.
- Benchmark (`ferrous-bench::compare`): renders lossless test footage once (built-in fractal+test-card scene, or your own clip), encodes it with each setting one at a time, and measures encode speed, bitrate and quality (SSIM/PSNR; VMAF when the FFmpeg build has libvmaf). Flags ★ best quality, ◆ best value (within a barely visible difference of the best, but the lightest), ⚡ lightest, among settings that keep up with 25% headroom. Options: equal-bitrate mode, sweep of each encoder's slow/middle/fast preset, cancel. Results have Use / Save as preset.
- Tested end to end with real FFmpeg/libx264 here; the window itself and GPU encoders are not yet verified visually/on hardware.

## GPU filters, GPU-resident capture, GPU figure, frame cap, audit pass
- **GPU filters** (`ferrous-render/src/gpufx.rs`): chroma key, colour correction, scroll, LUT and the background-removal mask as render passes before the composite; compiled lazily on first use. CPU twins remain and tests compare both.
- **GPU-resident capture** (`ferrous-capture/src/gpu_ring.rs`, `VideoSettings.gpu_capture`, off by default): the Windows Graphics Capture callback copies each frame GPU-to-GPU into a ring of 4 shared D3D11 textures and publishes a `SharedFrame`; the DX12 compositor opens the NT handle (adapter LUID checked) and caches it per slot. Only top-level scenes and layers without plugin or background-removal filters take this path; everything else, any error, or a different GPU falls back to the CPU frame, which keeps being produced for a short while after it was last needed. Not yet measured on real hardware.
- **Sharper downscaling**: area-averaged sampling for layers shrunk more than ~1.25:1 on both compositors.
- **System GPU figure**: `ferrous-sysmon/src/nvml.rs` loads `nvml.dll` dynamically (5 s after start) and reports card-level utilisation; the Windows "GPU Engine" counters are only a fallback because they were seen reading 50%+ on an idle app that RTSS showed at 5%. Task Manager's per-process figure shows the same inflation for a bare eframe window, so it is a counter artefact, not Ferrous.
- **Window frame rate** (`ui.max_fps`, default 60, clamped 15–480, 0 = unlimited): the UI thread sleeps to the frame interval; video frame rate is separate.
- **Startup stability**: wgpu on Windows is limited to Vulkan and DX12 unless `WGPU_BACKEND` is set; DX12 is tried first only when GPU capture is on; stage logging while the compositor starts; `native-crash.txt` from an unhandled-exception filter. The crash was intermittent and the OpenGL enumeration is the suspected cause, so it needs more launches to call it closed.
- **Audit pass** (static review, no real-GPU timings): persistent dynamic-offset uniform buffer instead of one buffer per layer per frame; capture wait sleeps after 50 spins; audio scratch buffers pre-sized; bounded engine-event, remote-client and remote-call channels; `convert` skips a wrong-sized frame instead of panicking; poisoned-lock recovery in transitions; `saturating_sub` on scene indices; bulk byte-to-float conversion in app-audio capture.
- Checked on Linux: workspace clippy with `-D warnings`, render/engine/output/remote/audio/capture/sysmon tests (compositor tests on a software Vulkan driver), Windows target type-checks. Screenshots in the README were retaken from this build.
- Still to do: measure GPU capture on and off at 1080p/1440p/4K on a real PC, move the background-removal mask readback to the GPU so those layers can stay GPU-resident, and retire the CPU render path except as a fallback once the GPU path is proven.

## Zero-copy NVENC, lean read-back, obs-teleport JPEG, HDR capture (tested on a Windows PC)
- **In-process NVENC** (`crates/ferrous-nvenc`): bindings generated with bindgen from FFmpeg's nv-codec-headers (SDK 13.1); `nvEncodeAPI64.dll` loaded at run time. `GpuEncoder` creates a D3D11 device on the compositor's adapter (by LUID), three BGRA slots shared D3D11 -> D3D12 (NT handles) that wgpu copies the canvas into, and two shared fences ("ready": D3D12 signals after the copy via wgpu's `add_signal_fence`; "free": D3D11 signals after the video processor read the slot, the render thread only reuses a free slot). The D3D11 video processor converts BGRA (sRGB, full) to NV12 (BT.709 limited) and scales; NVENC (sync mode, a pool of NV12 inputs and bitstream buffers sized for look-ahead and B-frames) encodes; a worker thread collects packets in order. Missed ticks and static scenes are filled by re-encoding the previous picture, so the stream is exactly one frame per tick. Rate control, preset, keyframes, look-ahead (recordings), quarter-res two-pass and B-frames map from the encoder settings; BT.709 VUI is written.
- **Muxing**: FFmpeg gets `-c:v copy` of MPEG-TS (H.264/HEVC) or IVF (AV1) written by `ferrous-output/src/es_mux.rs`, with PTS/DTS per frame and the random-access flag on keyframes. A bare elementary stream had no timestamps, and the user's FFmpeg (a November 2026 development build) then stopped reading the audio input after about 1.5 s; with TS the recording had complete audio (78.1 s of 78.1 s). Tests: CRC check value, packet framing, exact timing through FFmpeg for H.264 and HEVC, and B-frame (x264 `-bf 2`) timing through FFmpeg.
- **Engine**: outputs request a GPU encoder from the render thread (which owns the compositor) and fall back to FFmpeg on any failure; packets that arrive before the muxer is up are kept; a newly attached encoder clears the composition memo so a static scene still yields a first picture; during a transition the CPU-blended picture is pushed through the GPU for the encoders. Hardware Links of the program picture use the same encoder and feed the Link's existing MPEG-TS path (receivers unchanged). Audio received while FFmpeg is still opening its inputs is kept, so sound starts with the picture (a 3.5 s offset was measured before).
- **Read-back on demand**: `Renderer::set_bgra` / `set_nv12` / `set_nv12_jfif`; the GPU compositor skips the BGRA copy and map when nothing on the CPU looks at the picture that frame (outputs on GPU NV12 or GPU encoders, no preview due including the next pipelined frame, no transition, no virtual camera, no studio mode). The memo never hands out a frame lacking what is now wanted. Tested on the GPU compositor (software Vulkan): frames without BGRA carry NV12, the memo doesn't leak empty frames, alternating preview frames are all real.
- **JPEG Link like obs-teleport**: a JFIF variant of the NV12 shader (BT.601 full range); when a JPEG Link (4:2:0, canvas size) is the only YUV consumer, the program comes back as JFIF YCbCr and the Link compresses the planes with libjpeg-turbo's YUV path. Verified: JFIF values for a known colour on the GPU; a YCbCr JPEG decodes to the right colour; an engine-to-engine test (GPU sender, preview off) shows the colour on the receiver and counts frames made from GPU YCbCr.
- **HDR capture** (`ferrous-capture/src/hdr.rs`): when a display is in HDR (DisplayConfig advanced colour), Windows Graphics Capture runs in R16G16B16A16F (scRGB) and a D3D11 pixel shader (compiled at run time) tone-maps to BGRA: SDR white = Windows' SDR content brightness, highlights above 0.75 rolled off on max(RGB), sRGB encoded. The capture's own staging texture is reused for the CPU copy (the capture library made a new one every frame).
- **Fixes from testing on the user's PC**: GPU capture read the setting once at capture start (game capture started first, so it never ran); `-thread_queue_size` is rejected by new FFmpeg on inputs (probed and dropped); stopping a zero-copy recording left FFmpeg's input open (killed after 15 s, unplayable until Ferrous closed); a window saved at 64x64 reopened tiny every time; Game Capture didn't list anti-cheat/elevated games (limited-rights process query); the Link changed port on every setting change; the Hardware Link burst frames (look-ahead) and the receiver didn't pace them.
- Measured on the user's PC: recording 1440p60 HEVC, encoder 4,976 frames + repeats, 0 skipped; audio and video lengths equal; colour tags BT.709 limited. Over a remote-desktop session CoD ran at ~15 fps and HDR was off, so smoothness and HDR tone-mapping still need a test at the PC.
- Next: compare against OBS + obs-teleport on the same game; GPU preview (one device for compositor and window); AMF/QSV zero-copy.


## Overhead trims: GPU preview, off-thread game search, DX12 window, capture fences
- **GPU preview** (`gpu.rs` `PreviewPass`): with a preview due, the compositor also draws an RGBA copy at the preview width (aspect kept) with a box filter of up to 4x4 bilinear taps per output pixel, and reads back only that, per pipelined slot. The engine publishes it as the preview directly; the full BGRA read-back is no longer forced for the preview. Lavapipe test: 32x32 blue canvas -> 16x16 RGBA preview of the right colour.
- **Game search off the render thread**: `GameSource::follow` spawns a short-lived "game search" thread that finds the window and starts its capture; the render thread only polls for the answer. Cause found in the user's log: a recording started while CoD was loading got 2 frames in 23 s (the render loop was blocked reading window titles: `GetWindowText` sends WM_GETTEXT, which waits on a busy window), so FFmpeg never got data and the audio input timed out.
- **DX12 window**: eframe's adapter selector prefers a discrete DX12 adapter that can present to the window, then Vulkan; logged as "window drawn with ...".
- **Capture fences**: the GPU ring creates a shared `ID3D11Fence`, signals it after each copy and passes (fence id, handle, value) in `SharedFrame`; the DX12 compositor opens the fence once and stages `add_wait_fence` for the submission that draws the frame. No fence -> the old event-query wait; a fence that can't be opened -> CPU frames.
- **Measured here** (2-core cloud VM, 1440p JPEG q85): BGRA -> JPEG 4:2:0 18.3 ms/frame, 4:4:4 33.9 ms, GPU-made YCbCr -> JPEG 17.6 ms. The GPU YCbCr path saves read-back (5.5 MB vs 14.7 MB a frame), barely any CPU; 4:4:4 nearly doubles CPU and bytes.
- **CI**: `per_source_performance_is_measured` waited 4 s while Windows' system monitor deliberately takes its first sample after 5 s; it now waits for the sample (up to 20 s).
- Not yet run on the user's PC.

## Nothing slow on the render thread or the window thread
- **Source starts** (`sync_sources`): sources other than colour, test pattern and text are created on a "start source" thread; the render pass polls for the result (`CachedSource::starting`), ignores a start made with settings that have since changed, and abandons it when the source goes idle. Test: an image source's result arrives on a later pass; a settings change mid-start restarts with the new settings.
- **Supervisor** (`supervise`): the render thread only inspects output state; reconnects (main stream and extra destinations) run on a "reconnect" thread through `start_output`, so they get zero-copy NVENC (the render thread serves the encoder request instead of waiting on itself), and the outputs lock is not held while FFmpeg starts. Test: a TCP stream target that drops the connection gets a second connection with data, and rendering continues.
- **Links** are synced after the render thread starts.
- **Window**: `Engine::control()` returns a cloneable handle (shared state, audio engine, settings); the app starts record/stream/replay through it on a helper thread and shows the result as a toast; buttons read "Starting…" meanwhile and repeated presses are ignored. Test: a recording started from another thread writes a file.
- **CI fix**: `b_frames_keep_their_timing` ran FFmpeg's tee muxer with absolute Windows paths; it now runs in the temp folder with relative names.

## 1.0: Ferrous Studio, installer, Link and replay fixes: done

**Rename.** Everything a user sees is now *Ferrous Studio*: window and projector titles, `Ferrous Studio.exe`
(with Windows version info), the virtual camera ("Ferrous Studio Virtual Camera"), the VST3 host name, messages,
docs and the GitHub repository (`KelboLive/FerrousStudio`). Internal crate names stay `ferrous-*`. Settings move
to `%APPDATA%\Ferrous Studio`: on first launch the old `%APPDATA%\Ferrous` folder is copied there (replay
buffers, logs and hand-kept builds left out) and left untouched. Test: `paths::settings_carry_over_from_ferrous_without_scratch`.

**Installer.** `installer/FerrousStudio.iss` (Inno Setup 6), built by the Windows workflow: the app, FFmpeg and
ffprobe, the virtual camera DLL, the OBS plugin host, the example plugin, licences; the C runtime is linked into
the binaries (`.cargo/config.toml`, `+crt-static`); WebView2 is installed only where Windows lacks it; an optional
Windows Firewall rule lets Ferrous Link through. A `v*` tag publishes the installer and a portable zip as a
GitHub release with `docs/RELEASE_NOTES.md`.

**Hardware Link restart freeze.** Changing any Hardware Link setting with the in-process NVENC encoder froze the
app until Windows closed it: dropping the old Link joined its stream thread, which waited for data from the GPU
encoder, which only stops once the Link is gone. The stream reader now polls the Link's stop flag and the sender
drops its end of the channel first. Test: `externally_fed_link_stops_while_its_encoder_still_runs`; an HEVC
end-to-end test of the same path (`externally_fed_hevc_stream_decodes`) runs when its sample stream exists.

**Receiver "os error 3".** A saved FFmpeg path that no longer exists (an older install's folder) made every
Hardware Link receiver fail to start its decoder. `ffmpeg::locate` now falls back to the bundled FFmpeg, and the
error names the path tried. Confirmed on the stream PC: the Link showed a picture once the path was cleared.

**Hardware Link quality.** NVENC preset is a setting (P1–P7, default P6, also passed to the FFmpeg fallback);
keyframe every 2 s.

**Replay hitch every 2 s.** Measured on a saved vertical replay: 1,502 frames over 25.5 s, with a 37–67 ms hole at
every 2.0 s (both main and vertical replays). Cause: segments were cut with `-reset_timestamps 1` and joined with
FFmpeg's concat demuxer, which spaced them by an estimated duration. Segments now keep continuous timestamps and
are piped back to back into FFmpeg. Reproduced and fixed locally (gaps of 32–49 ms before, none after); test
`saved_replay_has_no_gaps_between_segments`. On the stream PC afterwards: 1,846 frames over 30.8 s, no gaps,
59.9 unique frames a second in motion.

**Startup "frame size mismatch".** The first frame or two after a vertical output starts come from a read-back
requested before the output existed (preview only, no picture); they are now skipped quietly.

## After 1.0: TikTok LIVE Chat, Bloodmoon, Stats and source menu (in progress)

Nothing in this section has been in a Windows build yet; it builds and tests on the Linux host.

**TikTok LIVE Chat dock.** Rebuilt in the "Stream Deck" design: LIVE pill with timer, Watching now tile with a
5-minute trend and peak, Diamonds tile with an estimated USD value (rate settable, default $0.005 a diamond), chips
for likes, follows, shares and top gifter, All / Chat / Gifts / Activity tabs, gift cards with TikTok's own gift
picture, name, value and count. Right-click sets the number tiles and chat text sizes separately (S–XL, Ctrl +
scroll to fine-tune). New messages fade in and the list glides to them on an S-curve; scrolling up shows a "↓ N
new" button. All motion follows Settings › Animations.

**Bloodmoon theme and Gore level.** Black-and-crimson theme. Spatter and smears are drawn behind the docks (never
over controls); drips run down the docks' side edges in the gutters, beading, branching and dropping. Gore level:
Subtle, Bloody, Gruesome (adds pools and gushes). Spatter and smears are made once as textures from metaballs and
noise (no two alike, none round). Handprints were tried and left out: they didn't look real. Tests:
`gore::tests::*`.

**HEVC / AV1 to Twitch warning.** The pre-flight check warns before going live when Twitch (main stream or a
destination) is set to HEVC or AV1, which Twitch refuses.

**Scale filtering and blending modes (per source, as in OBS).** Each source now has a Scale Filtering choice
(Default, Point, Bilinear, Bicubic, Lanczos, Area) and a Blending Mode (Normal, Additive, Subtract, Screen,
Multiply, Lighten, Darken), saved with the scene and read from OBS imports. Default and Normal are exactly the
previous behaviour, so nothing changes until you pick something else. GPU: one pipeline per blend mode, filters
in the layer shader (Bicubic is Catmull-Rom 4 x 4, Lanczos is Lanczos-3 6 x 6). CPU fallback: same blending and
Point/Bilinear; Bicubic and Lanczos use Default there. Tests: `blend_modes_and_filters_match_the_cpu` (every
mode, GPU vs CPU within 3 levels), `bicubic_and_lanczos_are_sharper_than_bilinear`.

**Stats dock redesign (option B, "health board").** A health pill (All smooth / Under strain / Struggling) and
groups (Rendering, Ferrous Studio, System, Storage) with bars for frame time, CPU, GPU and memory, which turn
amber and red as they near their limits. Missed frames show as a red pill when there are any. Groups flow into
columns when the dock is wide. Outputs, audio and network sections are unchanged.

**Sources and Scenes docks.** The bottom toolbar no longer wraps onto a second line: it is pinned to the bottom of the
dock as one row of equal buttons that shrink together as the dock narrows, and the list above it scrolls on its own.
Scenes gained Move up / Move down buttons.

**OBS's source right-click menu.** Same order and names as OBS, in the Sources list and on the canvas: Add Source, Open
Source Projector (windowed; double-click for full screen), Save Source Screenshot (PNG in the screenshots folder, the
source alone with its filters), Set Color (row tint), Scale Filtering, Blending Mode, Show / Hide Transition (Fade,
Slide, Zoom with a duration; they play on stream and recordings too), Resize output (source size) (asks first), Order,
Transform, Copy, Paste (Reference), Paste (Duplicate), Copy / Paste Filters, then Hide, Lock, Duplicate, Keep running,
Remove, Rename, Filters and Properties. Keys as in OBS: F2, Del, Ctrl+C, Ctrl+V. The engine got `watch_source`, which
renders one item alone about 30 times a second only while a projector or screenshot needs it. Tests:
`item_transitions_run_from_gone_to_fully_shown`, `paste_reference_clones_the_source_and_paste_duplicate_copies_it`,
`new_item_settings_default_to_the_old_behaviour_and_round_trip`.

**Not verified here:** the full engine test suite did not finish inside the time limit on this host, so only the
core, render and app suites were run to completion; the engine's end-to-end tests run in CI.

**Performance Monitor redesign (option B, source cards).** One chart with both lines (Ferrous Studio CPU as a share of
all cores, system GPU), a legend with live numbers, gridlines labelled in percent, "60 s ago" / "now" under the ends and
the latest value written at the end of each line. Below it one card per source or output: name and total ms on top,
Capture / Compositing / GPU est. in three labelled columns, then small graphs captioned "CPU, last 60 s" and "GPU, last
60 s". Cards flow into columns in a wide dock; the old seven-column table is gone. Sort by cost now orders by the
per-frame time shown on the cards.

**Pending:** Windows testing of the new Performance Monitor, menu, projector and transitions on the stream PC.

### Game Capture audio, Link audio and OBS import (after 1.0)

- Game Capture has a "Capture the game's audio" option (per-process WASAPI loopback of the followed game) that feeds the source's mixer channel and so track 0, which Ferrous Link sends. The Link transport itself was already covered by `jpeg_link_with_pin_audio_and_stats`; the missing audio was Game Capture having none. Not verified on Windows yet.
- TikTok LIVE Chat dock: width is clamped to the visible clip so tiles, tabs and text no longer run off the right edge; every tile and chip has a hover tooltip.
- Guided OBS import (File menu and Scene Collection menu): detects OBS's data folder, imports chosen collections and an OBS profile (sizes, fps, bitrates, recordings folder, service; never the stream key) as new "(from OBS)" entries, then shows a checklist. Test: `profile_import_reads_video_audio_and_never_the_key`.

## Efficiency plan from the OBS comparison (agreed; steps 1-3 written, none built or run on Windows yet)

**Why.** Measured on a dual-PC setup: the stream PC (RTX 2070 SUPER) receives a 2560x1440 60 fps HEVC Ferrous Link
feed and streams a vertical 1080x1920 canvas to TikTok LIVE. A run with the performance log showed the engine healthy
(60 fps, no missed frames, 3-5 ms of work per frame, all of it in the vertical canvas step), but Task Manager showed
3D at about 43 % and Video Decode at about 33 %, with ffmpeg.exe at about 32 % GPU and Ferrous Studio at about 20 % GPU
and 13 % CPU. The window was not the cause there (effects off, 30 fps cap).

**What the code does that OBS does not.**
- The Link feed is decoded by a separate ffmpeg.exe (`-hwaccel auto`), copied from the GPU into system memory, piped to
  Ferrous (5.5 MB of NV12 per frame), converted to BGRA on the CPU (`codec::nv12_to_bgra`, 14.7 MB per frame) and
  uploaded to the GPU again. Media and webcam sources take the same path.
- Vertical outputs (TikTok stream, vertical replay, vertical recording) started through `Output::start` (FFmpeg pipe),
  not `start_output`, so they skipped the in-process NVENC path the horizontal output uses. (Correction: the NV12 for
  them was made on the CPU from a BGRA read-back, not on the GPU.)
- Browser sources go through headless Edge, CPU readback, WebP, a socket, a decode and an upload. OBS shares a GPU texture.

**Agreed order (each step is its own change, built and verified before the next).**
1. **Vertical zero-copy encoding.** Route vertical stream, replay and recording through the in-process encoder.
   Quality gate: confirm the in-process encoder applies the configured preset, tune, multipass, B-frames, B-ref mode and
   spatial AQ; if any is not supported, match it or keep that output on the FFmpeg path and say so. Falls back to FFmpeg on any
   failure, as the horizontal path does.
   *Status: written. Vertical outputs ask the render thread for an encoder on the vertical renderer
   (`EncoderRequest.vertical`). The in-process encoder now matches FFmpeg for all outputs: full-resolution first pass on
   p6/p7 (quarter otherwise). B-frames as references (middle mode) is written but OFF unless FERROUS_NVENC_BREF is set: on the
   first real TikTok run (HEVC, 3 B-frames) the picture froze while the sound carried on, and B-frames at 0 moved. Whether B-frames
   alone are fine in-process, or only the reference mode breaks, is untested.
   Not verified on hardware: spatial-AQ strength defaults and the D3D11 RGB-to-NV12 conversion against the old CPU
   converter need a side-by-side look at the TikTok stream.*
2. **Link feed NV12 on the GPU (phase 1).** The receiver keeps NV12 (new `VideoFrame::src_nv12`, `data` empty) and the
   compositor uploads the Y and UV planes and converts in a shader. The shader does the same integer maths as
   `nv12_to_bgra` (BT.709 limited range, Q13, nearest chroma), so the result must match it bit for bit; a test runs it on the
   software Vulkan device here and compares every byte. CPU consumers get a lazily converted BGRA frame (cached); the engine
   falls back to it whenever the compositor is the CPU one or a CPU-only filter is in the chain.
   *Status: written; the bit-for-bit test passes (test `nv12_sources_convert_on_the_gpu_byte_for_byte_like_the_cpu`).*
3. **Decode inside the program** instead of a separate ffmpeg.exe, for the Link feed first, then media and webcam sources.
   Removes the pipe and the extra process and lets decoded frames stay on the GPU.
   *Status: Link done in code, not run on Windows. `tsdemux.rs` splits the transport stream into pictures (tested
   against real FFmpeg output, any chunking); `mfdec.rs` decodes them with Windows' Media Foundation decoder through
   Direct3D 11 (GPU video engine) and reads NV12 back; `native.rs` runs the loop. The receiver tries it first and
   switches to the old ffmpeg.exe path if it can't start, errors, or shows nothing for 3 s (setting
   `FERROUS_LINK_FFMPEG=1` forces FFmpeg). Pictures still make one GPU-to-memory copy, so "no round trip" is not done yet.
   H.264 decodes with Windows alone; HEVC needs Windows' HEVC extension, else it falls back. Media and webcam
   sources are not moved yet.*
4. **Browser sources as GPU textures** (shared texture, per-source switch, transparency self-test, fallback to the current
   WebP path). The largest job; matters most where several browser overlays run.

**Audit of the OBS techniques we might be missing (written, not built).**
- *Hidden sources:* already handled: only visible items of scenes on screen run, the rest stop after 10 s (tests exist). Two gaps
  fixed: the program scene's items now follow the canvases actually drawn (a main-only item rests while only the vertical canvas
  is drawn, and a vertical-only item now starts, which it did not before when its main visibility was off); sources that bring
  sound keep running while visible on either layout (`CanvasUse`, `shown_items_for`, test
  `only_the_canvas_being_drawn_decides_what_runs`).
- *Culling:* the GPU compositor now skips layers that can't draw (invisible, zero size, or entirely outside the canvas): no
  upload, no NV12 conversion, no filter passes, no bind group (`layer_draws`; test `layers_that_draw_nothing_are_not_uploaded`).
- *Scaler:* already area-aware for downscaling (several taps above ~1.25 texels per pixel); nothing cheap to gain without
  losing sharpness.
- *One encode for stream and recording:* not done. Each output starts its own encoder, and a recording normally uses different
  settings (quality mode, bitrate) from the stream, so sharing only helps when the user picks "same as stream". It needs a setting
  and a packet fan-out; worth doing only if streaming and recording at once is common.

**Per-pass GPU timing (written, not built).** The perf log now ends each summary with `GPU per pass: main canvas X ms,
vertical canvas Y ms, NV12 conversion ... ms` (average over the frames each pass actually ran, with a count). It uses the
adapter's timestamp queries, so it reads "not measured" where those aren't available. Test:
`nv12_sources_convert_on_the_gpu_byte_for_byte_like_the_cpu` also checks the timings are handed out once.

**Crop-aware NV12 conversion (done, tested on software Vulkan, not yet run on hardware).** An NV12 layer that is unrotated, unfiltered and not drawn twice uploads and converts only the part of the picture its transform puts on the canvas (plus a filter margin, even-aligned, clamped to the picture, past the crop edge too). A 2560x1440 source shown 52% wide (the vertical canvas) uploads about half the bytes and converts about half the pixels; a crop or a layer hanging off the canvas saves more. Texture coordinates become relative to the region and the cache is keyed by region. Test: 8 transforms x 6 filters compared with the whole-picture path: bilinear/area/auto identical, bicubic/Lanczos within 1 level (rounding), nearest-pixel allowed to flip on exact texel boundaries. Found and fixed while testing: the region was clamped to the crop box, but filters read pixels just past the crop edge.

**In-process webcam (item 7: written, type-checked for Windows, not run).** `crates/ferrous-capture/src/mfcam.rs`: Media Foundation source reader on the device (found by friendly name), picks the native format closest to the requested size and rate, asks the reader for NV12 (it converts YUY2 and decodes Motion JPEG), hands frames to the compositor as `src_nv12` so the GPU converts them. Default for devices with no audio of their own (decision 2026-11-17: FFmpeg stays as a fallback only); `FERROUS_FFMPEG_CAMERA=1` forces FFmpeg, and a failed start logs why and uses it. Media files are not done: FFmpeg's decode and `-re` pacing, looping and audio are a larger job, and the Link decoder path can't be reused until it takes file input. First hardware check: look for `camera picture: WxH, row pitch N` in the log and a correct picture.

**Link pictures kept on the GPU (item 3: written, type-checked for Windows, not run; checkbox, off by default).** Settings → Video → "Keep Ferrous Link pictures on the GPU (experimental)" (`VideoSettings::gpu_link_frames`). When on, and the compositor takes shared textures, the engine tells `ferrous-link` the compositor's adapter LUID (`set_gpu_frames`). The decoder then creates its D3D11 device on that adapter, converts each decoded NV12 texture to BGRA with the video processor (BT.709 limited to full, source rect = announced size) and publishes it through the shared ring (`gpu_ring.rs`, moved from `ferrous-capture` into `ferrous-link`), so the compositor imports it like a game capture and the picture never visits memory. Fallbacks: any failure in that path (logged once) returns to the NV12 readback; if the compositor stops taking shared frames, or a consumer asks for pixels of a GPU picture, `set_gpu_frames(None)` switches the decoder back with its next picture. Takes effect when the Link reconnects. Not yet checked: the video processor's colours against the shader's (look for a shift on a known colour), and the GPU reading with it on vs off. Promotion: checkbox now; default on after clean streams, including a second machine.

**Media files in the program (item 7b: written, type-checked for Windows, not run).** `crates/ferrous-capture/src/mfmedia.rs`: Media Foundation source reader on the file or URL; with "hardware decoding" on, the GPU's decoder (a D3D11 device manager) and NV12 straight to the compositor's NV12 path; software decode otherwise. Audio is asked for as 48 kHz stereo float and fed to the mixer. Samples are paced to their own timestamps (like `-re`), looping seeks to the start and carries on the clock without gaps beyond the decoder flush, a stall doesn't make it rush. The default for Media sources; FFmpeg is the fallback when Windows can't open the file (MKV, WebM, codecs Windows lacks) and `FERROUS_FFMPEG_MEDIA=1` forces FFmpeg. Not verified on hardware: chroma alignment on software pictures (look at colours), audio/video sync over a long loop, and the loop seam.

**Limit capture framerate (written, type-checked for Windows, not run).** Display, Window and Game capture each have "Limit capture framerate" (`max_fps`, 0 = automatic). Windows Graphics Capture is asked for a minimum update interval of 0.9/N seconds when N is below the canvas rate; otherwise the automatic limit (0.75/canvas rate) stays. Needs Windows 11 22H2; older versions capture every frame. Changing it on a Game capture restarts that capture.

**What the Stream PC measurements say about the next steps (2026-11-17).**
- With NVIDIA Broadcast closed the whole GPU was at 18 %, and Ferrous was 17.5 % with Link on against 17.8 % with the Link
  source off: the Link feed now costs Ferrous almost no extra GPU time. The 18 % baseline is something else (not the window:
  minimised and preview-off readings matched). The per-pass timing above is how to find it.
- Decode: the GPU's decoder is the only thing the Link feed still loads (about 35 % Video Decode at 2560x1440 60 fps).
- The collection on that PC has a single item, Ferrous Link, scaled 0.8165 on the 1080x1920 canvas and shifted 505 px left, so
  only the middle ~52 % of the width (about 1,320 x 1,440 source pixels of 2,560 x 1,440) is visible. A feed sized to what is
  shown (for example 1,080 x 1,176) is about a third of the pixels, so decode and network would fall by about that much.
- Webcam, media and browser sources are not in that collection, so in-process decode for them (step 3b) and browser
  textures (step 4) would change nothing there. Browser textures are also not reachable through the current approach (headless
  Edge over the DevTools protocol cannot hand over a GPU texture; it needs CEF or WebView2 with a window capture, and whether
  the alpha channel survives that is unproven).
- Estimated gains of keeping decoded frames on the GPU (5.5 MB per frame copied out and back, about 330 MB/s each way) and of
  converting NV12 only at the drawn size (one 1440p BGRA write and read per frame) are each well under 1 % of CPU or GPU on
  these numbers; held until the new timing says otherwise.
- Proposed next: let the receiver tell the sender what part of the picture and at what size it needs (a new Link message), so
  the Gaming PC encodes only that.

**Suggestions for later.**
- Keep decoded frames on the GPU with no round trip. Step 3 is most of the way there.
- A window that redraws only what changed (egui repaints the whole window about 59 times a second while a preview plays;
  low priority where effects are off and the frame rate is capped).

**Already done and waiting for a build.** `FramePool` in `ferrous-capture/src/ffsource.rs` reuses frame buffers for
FFmpeg-backed sources (they allocated and zeroed a new 8 MB buffer per 1080p frame); test
`frame_pool_reuses_buffers_once_released`. `ferrous_core::FramePool` does a similar job for the Link receiver; the two could be merged.

**Rules for all of the above.** Nothing that changes picture quality ships without being flagged and approved first.
GPU code is tested on the software Vulkan device here; the Windows-specific parts need a run on a real PC with the
performance log (`Run with performance log.bat`) before they count as verified.

### OBS second pass and feature audit (2026-11-17)

Read libobs, obs-nvenc, win-capture, win-dshow, obs-ffmpeg and obs-browser against Ferrous. Changes: Windows is kept awake while streaming or recording (as OBS does); the audio mix thread registers with MMCSS ("Audio"); the compositor reuses a layer's bind group while its texture is unchanged; the in-process webcam and media readers recycle their picture buffers (no per-frame allocation or clearing), the webcam reader asks for the picture size only when the reader flags a type change, and the Link GPU path keeps its video context instead of querying it per frame. Not done: a shared scaled mix for outputs of the same size (each encoder converts and scales on its own thread; sharing needs a restructure of the encode path that can't be tested off Windows). Not yet run on Windows hardware.

### NVIDIA follow-ups (2026-11-17)

New profiles use NVENC by default when an NVIDIA driver is present. HEVC B-frames as references are on for recordings only (`Config::b_ref`; `FERROUS_NVENC_BREF` still forces them on everywhere, for the TikTok freeze investigation). The Stats dock shows the GPU clock (red when the card is busy but below 60% of its maximum), a "limited (not administrator)" GPU priority line, and the names of other programs holding a video-encoder session (NVML). The performance log writes the GPU clock, power state and encoder load every 10 s. Not yet run on Windows hardware.

### Leak and growth audit (2026-11-17)
Walked every long-lived queue, cache, map, thread and COM/NVENC handle. Fixed: the Link receiver's decoded-frame timeline was capped at 240 frames (up to ~2 GB at 1080p when a Link source ran undrawn); now 32 (jitter delay is at most 150 ms, so live pictures are never affected). Media Foundation start/shutdown is now balanced in the webcam, media and Link decoder paths (new `MfSession` guard in `ferrous-capture::mfcam`; decoder shuts down on a failed build too). Verified bounded or correctly released: render bind-group/texture caches (evicted), NVENC `Worker`/`Session`/`GpuEncoder` drops (unmap, unregister, destroy bitstream, then session), FFmpeg child processes (kill, wait, join), audio and capture channels. Unconfirmed until a Windows 30+ minute run: whether the timeline cap fully explains the earlier ~1.5 GB growth.

### Optimization pass on recent features (2026-11-19)
Reviewed the Link decode path, sysmon/NVML, render timing, camera/media readers and the Performance dock. Changes: the Performance dock's per-source histories and smoothing values are now pruned when a source or output goes away (they grew with every source ever seen) and smoothing no longer allocates a String per value per frame; NVML entry points are resolved once instead of every second, and NVML is shut down when the monitor ends. Checked and left alone: Link frame buffers are already pooled (no per-frame allocation or zero-fill), cached decoder views keep their textures alive so addresses can't be reused, per-frame GPU timestamps cost one 16-byte read-back (not worth gating), the 240→32 Link backlog cap stands. Not verified on Windows hardware.

### Single-PC streaming audit (2026-11-19)
Looked for anything that takes GPU/CPU/memory from a game on the same PC. Changes: while another window is in front of Ferrous (not just minimised), the preview is drawn at no more than 30 fps (setting "Slow the preview to 30 fps while another window is in front", on by default, in the preview menu; a lower user cap stays), and the mixer's meter repaint drops from 60 fps to 20 fps (10 fps -> 4 fps idle; 2 fps minimised) instead of redrawing the whole window at full rate to animate meters behind a game. Checked and fine: scene collection is shared by Arc (no per-frame clone), per-source perf copy runs twice a second, theme animations already stop when unfocused, render thread is above-normal and GPU priority realtime/high like OBS, hidden browser sources are stopped after the idle grace. Open, not changed: a large animated browser source costs a core or more to decode (WebP via CDP screencast); a covered window still redraws if Windows doesn't report it minimised, as winit has no occlusion event on Windows; not measured on hardware.

### GoXLR integration and Soundboard (2026-11-19)
Built both features requested for Kristen's single-PC setup, per her go-ahead; no packaged build made yet (not requested).

**GoXLR/GoXLR Mini (`ferrous-audio::goxlr`).** Detected purely by Windows audio device name (no stream opened, so polling every few seconds is cheap): any output device labelled System/Game/Chat/Music/Sample from a device whose name contains "GoXLR"/"TC-Helicon", plus its "Chat Mic" input. Detection runs at startup and every 3 s thereafter; the mixer group and the Settings "Set up my GoXLR" button only appear when one is actually plugged in (`FerrousApp::goxlr`). "Set up my GoXLR" adds each playback channel and the mic as its own permanent mixer channel (own fader, mute, filters, tracks, monitor, delay — all persisted per-channel in the new `AudioSettings.extra_inputs`), tagged `group: "GoXLR"`. If the GoXLR is later unplugged, its channels grey out ("no device") rather than disappearing, and "Remove GoXLR channels" clears them. In the Audio Mixer, grouped channels can be collapsed into one meter+mute row (chosen over a combined master fader, so individual faders are never hidden/merged) via a new ▾/▸ header in both the strip (vertical) and list (horizontal) layouts; the collapsed state persists in `UiSettings.mixer_collapsed_groups`.

**Soundboard (`ferrous-audio::soundboard`, `Dock::Soundboard`).** A grid of sound pads (custom audio files, OneShot/Loop/Hold playback, Restart/Overlap/StopIfPlaying retrigger, per-pad volume and color), each bindable to a global hotkey chosen by the user (`HotkeyAction::PlaySound`/`StopAllSounds`; hotkeys now report press *and* release, needed for Hold mode). Playback mixes on its own real-time thread into a single permanent "Soundboard" mixer channel, reusing the existing mixer/metering/mute machinery. A pad can duck other channels (default: the mic) by a configurable dB amount while it plays, via a new per-channel `duck` multiplier separate from the user's own fader. Pads decode audio with Media Foundation (WAV/MP3/AAC/FLAC/WMA) — no FFmpeg, no extra process; **OGG Vorbis is not supported** (no built-in Windows decoder) and a pad using one shows a clear error rather than failing silently. Pads are re-read from settings at trigger time, so editing one takes effect on its next press with no restart.

**Known gap:** the Soundboard's ducking amount/channels (`SoundboardSettings.duck_db`/`duck_channels`) has no editor yet — only settable by hand-editing the settings file. Not yet run on Windows hardware (GoXLR device-name matching, Media Foundation decoding, and the hold-release hotkey path are all unverified against real hardware/devices). `cargo check` is clean on both the host and `x86_64-pc-windows-gnu` targets, and `ferrous-audio`'s unit tests (goxlr matching, soundboard voice/retrigger/ducking logic) all pass.

### GoXLR/Soundboard optimization and leak pass (2026-11-19)
Reviewed the two features just built for background overhead (cost paid even while neither is being used) and unbounded growth. Fixed:
- **Hotkey sync was rebuilding and cloning the whole hotkey list every repaint**, not just while the Soundboard dock is open — it runs in the main per-frame loop. Now the merge only happens on frames where a pad actually has a hotkey bound (most setups won't); otherwise it's the original cheap `sync` call, unchanged from before this feature existed.
- **Soundboard's mix thread reallocated its 10 ms scratch buffer every tick, forever**, including while completely idle (no pads playing) — the normal state for most of a session. It now reuses one buffer (`mix.fill(0.0)` instead of `vec![0f32; n]`), matching the `scratch` buffer pattern the main audio mixer already uses.
- **The "which pads are playing" snapshot was rebuilt and re-locked every 10 ms tick even when nothing changed** (again, the idle case). Now skipped unless the audible set actually differs from last tick.
- **Ducking could leave a channel stuck quiet.** If the ducked channel list changed, or ducking was turned off, while a channel's `duck` multiplier was mid-fade, nothing ever pushed it back to 1.0 — it would stay however quiet it last was for the rest of the session. `release_departing` now resets any channel leaving the ducked set immediately when the setting changes, and on the engine's own shutdown.

Checked and already fine: the decoded-clip cache is LRU-bounded at 24 clips (`CACHE_CLIPS`), so a big sound library can't be decoded into memory all at once; `SoundboardEngine::drop` joins its thread; GoXLR's 3 s re-detect poll only enumerates device names (no stream opened), the same cost already paid by the existing device-picker UI. Added tests: cache eviction bookkeeping, duck-release-on-change (both directions), and a soak test that hammers the real engine's command channel for 300 ms then confirms its thread drops promptly and ducking is released on shutdown. `cargo check` stays clean (zero warnings) on host, full workspace, and `x86_64-pc-windows-gnu`; all 9 soundboard unit/integration tests pass. Not yet measured on Windows hardware — the fixes are all allocation/lock-contention level, worth a real CPU/memory trace before and after once there's a build.

## Reconciliation with the security/UI line (2026-12-01)

The full source above was imported as the new base and the 1.0.2-1.0.3 work was ported onto it:

- **Link protocol v4 / SPAKE2** into the newer Link (native decoder, GPU ring, TS demux untouched by the handshake change). 24 unit and 14 e2e tests pass.
- **Diagnostics and the update check**, including `Help -> Save diagnostics` and the startup/manual GitHub notice.
- **Calmer UI and accessibility**: Project menu, no Edit menu, Focus mode, Record/Stream-first Controls with More, five settings tabs + More, search focus/Enter/Esc, focus rings, source-row keyboard/hover, fader keys, Add Source/theme-card focus.
- **Idle Link fix**: a Program Link only keeps the canvas composing while a receiver is connected, and a zero-copy Hardware Link's GPU encoder is fed only while an output or receiver is active.
- **Fuzz targets, user guide, issue forms, release-tool tests, strict CI, advisories, deny and nextest config**.
- Version 1.1.0, GPL-3.0-or-later (the TikTok LIVE dock requires it).

Fixed while reconciling:

- `ferrous-render`, `a_partly_visible_nv12_picture_draws_exactly_like_the_whole_of_it`: at 1:1 with a source exactly half a pixel off the canvas grid, the cropped NV12 texture and the whole picture rounded nearest sampling differently. `nv12_region` now falls back to the whole picture for that rare placement, which is exact and still passes every case.
- `ferrous-render`, `gpu_filter_chains_run_in_order`: a three-pass GPU chain quantises to the 8-bit intermediate at every pass while the CPU reference stays in f32; ten levels is still rounding-level and catches an order or colour bug. The individual filter tests keep their tighter tolerances.
- The Soundboard shutdown test now sends play/release commands with an empty file so it measures command/mixing/ducking shutdown without a Media Foundation decode; the test drops in 0.3 s instead of hanging for minutes.

Still open:

- `SoundboardEngine::drop` still joins its worker. A decode in flight can hold it for minutes on this machine, so app shutdown while a Soundboard file is decoding is still a real (pre-existing) latency risk.
- Dependency advisories RUSTSEC-2026-0594 (`cookie`) and RUSTSEC-2026-0592 (`url`) were fixed by updating to 0.18.3 and 2.5.9. `chrono` is unmaintained (RUSTSEC-2026-0543) but not vulnerable; it is ignored in `deny.toml` with that note.

## 1.1.0 released (2026-12-01)

`main` now carries the reconciled full-featured tree: merge `8bf4351` has the same tree as the
CI-verified `801f810`, and the old lean main is preserved as `legacy/lean-1.0.3` (`cb96292`).
A follow-up restored files that only existed on that line: the winget manifests, Dependabot
config, `.git-blame-ignore-revs`, and the README/social images.

GitHub Actions run `46561948887` on tag `v1.1.0` passed workflow lint, docs links, release-tool
tests, format, clippy, deny, rustdoc, all 300 tests, the installer/portable build and the release
job. The published asset SHA-256 values match `SHA256SUMS` and the build provenance attestation
verifies. The winget 1.1.0 manifests are prepared in the repository; their pull request waits for
#492917 (1.0.2) to merge.


## Performance and latency audit (2026-12-01)

The full audit is in docs/archive/PERFORMANCE-AUDIT.md: measured idle/active GPU, VRAM and CPU numbers before and after the 1.1.1 work, plus every finding by subsystem with fixed/open status and a 1.1.2/1.1.3 roadmap.

Headline measured changes: an empty scene went from ~24% 3D-engine use and 706 MB VRAM to ~1% and 197 MB; a 2560x1440 display capture with the preview at 30 fps is ~13% and 397 MB flat over minutes; the 60 fps preview/composition path is ~21% and also flat. Capture and media now run at the canvas rate, the idle preview composes only when due, and the UI no longer sleeps for its frame cap.


## 1.1.1 released (2026-12-01)

Tag v1.1.1 was cut on main merge e78f6b1. Run 46591398285 passed checks, all 339 tests, the installer/portable build and published the release. Both assets match SHA256SUMS and the installer attestation verifies. The winget 1.1.1 manifests are prepared (GPL-3.0-or-later) and await the 1.0.2 winget PR.

The first main run after the merge had two recording tests time out while the tag build was running concurrently; the tag run of the same tree passed them. The main test job was re-run on an idle runner.

