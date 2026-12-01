# Ferrous Studio performance and latency audit

**Date:** 2026-12-01  
**Branch:** `release/1.1.2` (the measurements below were taken on the 1.1.1 audit branch, `fix/gpu-and-version`)  
**Machine:** Windows 11, NVIDIA RTX 4070 Ti SUPER, 2560×1440 HDR display, 60/144 Hz  
**Method:** `\GPU Engine(*)\Utilization Percentage` per engine, `\GPU Process Memory(*)\Dedicated Usage`,
`nvidia-smi`, per-process CPU-time deltas, `FERROUS_GPU_STATS=1`, and the engine's frame log. This is a
desktop build with optimized codegen, not a release installer.

Status tags: **fixed (1.1.1)** = landed in 1.1.1; **fixed (1.1.2)** = committed on `release/1.1.2`;
**open** = still to do, grouped by priority at the end.

The companion deep dive into OBS Studio's rendering path and how it compares is
[OBS-RENDERING.md](OBS-RENDERING.md).

---

## 1. Measured before/after

Same copied profile (display capture, Link “Gaming PC”, GPU preview on, zero-copy encoding on,
`gpu_priority` on, no glass/motion theme).

| Metric | 1.1.0 | 1.1.1 branch | Change |
|---|---:|---:|---:|
| Empty scene, 3D engine | ~24 % (3–28 %) | ~1 % (0–2 %) | −96 % |
| Empty scene, dedicated VRAM | 706 MB | 197 MB | −72 % |
| Empty scene, compositions | 60 /s | 0 after the first | eliminated |
| Display capture 30 fps preview, 3D | 15–28 % | ~13 % (8–18 %) | ≈ −30 % |
| Display capture 60 fps, 3D | ~24 % | ~21 % (18–27 %) | ≈ −15 % |
| Display capture, VRAM | 706 MB | 397 MB | −44 % |
| Display capture + Link, VRAM | 706 MB | 506 MB | −28 % |
| Display capture + Link, CPU | 8.07 % of one core | 5.73 % | −29 % |
| Display capture, VRAM over 100 s | climbing in 14.7 MB steps | flat | no growth |
| Window capture (261×403), CPU | not measured | 16.5 % of one core | still high; follow search open |
| Game capture (static), CPU | not measured | 7.5 % of one core | still high; follow search open |
| Capture rate | 80 fps on a 60 fps canvas | 60 fps | −25 % |
| FFmpeg media | file’s native rate | canvas rate only when higher | no duplicate low-fps frames |
| Unsampled browser source | ~60 decodes/s | 0 | eliminated |
| Layout serialisation | every UI frame | only on change | eliminated |
| Profile save | fsync + backup every 10 s | only when changed | eliminated |
| System monitor | 1 Hz forever | only with Stats/Performance open | eliminated when closed |

These are the 1.1.1 numbers; the 1.1.2 release was not re-measured on this machine. Most of the
1.1.2 work is correctness and structural cleanup, so the 1.1.1 figures still describe the branch's
cost profile. The one measured 1.1.2 win is the bounded nested-scene composition: on a 1920×1080
realistic scene the single-item path was 3.7–5.1× faster at PSNR ≥53 dB / SSIM ≥0.9987; see §2.

The remaining 60 fps composition cost is the full 2560×1440 compose plus the HDR tone-map, both
required for a 60 fps stream. NVENC runs on its own engine.

---

## 2. Renderer / GPU

### Fixed in 1.1.1
- **Idle composition.** The main canvas was composed every frame whenever a preview was enabled,
  even for an unchanged scene. It now composes on preview-due frames; a memo hit reuses the frame and
  can reuse the window preview texture. An empty/static scene composes once and stops
  (`crates/ferrous-engine/src/lib.rs`, `crates/ferrous-render/src/{lib,gpu}.rs`).
- **Preview rate.** An “unlimited” preview is capped at the window’s redraw rate; composing more
  frames than the window can show was invisible work.
- **Preview correctness.** A memo hit is allowed only when the window preview texture was drawn from
  the same layer set; preview resizes and layer-show/hide/reorder now redraw. A scene change or
  transition end forces one fresh draw (main and vertical).
- **HDR tone-map SRV cache.** The tone mapper no longer creates a shader-resource view per frame.
- **Program preview captured before Link Scene compositions**, so a Link cannot clear it.

### Fixed in 1.1.2
- **Auxiliary compositions no longer drain the program pipeline.** Projector, multiview, Studio
  Mode, Link-scene and source-view compositions use an auxiliary slot that does not call
  `discard_pending()` on the program frame, so live projectors and multiview keep the pipelined
  read-back (`28cade9`).
- **Source projector conversion.** The last converted picture is cached by item/frame identity and
  BGRA→RGBA runs in whole rows into a right-sized buffer, so a static projector skips the per-pixel
  conversion entirely.
- **Studio mode preview gating.** The studio canvas is composed only when its preview is due, not
  every frame; the program keeps its pipelined read-back on off frames (`studio_preview_on`).
- **Vertical preview gating.** The vertical canvas is composed only when a vertical output or
  transition needs it, or its preview is due and `pcfg.vertical` is on; a memo hit no longer
  republishes the window-vertical texture.
- **Transitions.** The blended frame and the wipe luma map are reused across transition frames
  (no full-frame allocation or map rebuild per frame), matte blending reuses the same scratch, and
  the stinger source is created and reaped off the render thread.
- **Vertical NV12 producer (correctness).** Vertical outputs that take the GPU’s NV12 now set the
  vertical renderer’s NV12 output; before, they received a frame with neither pixels nor planes.
  Covered by a unit test (`vertical_nv12_is_produced_for_nv12_only_outputs`).
- **Bounded nested scenes (single item).** A lone item that fills the nested canvas exactly is
  passed through with the parent’s transform (no composition, no copy); a single unrotated item is
  composed at only the visible size and drawn back at exactly the original place/size, memoised by
  that size. Multi-item and rotated scenes keep the full-canvas path. Measured on a 1920×1080
  realistic scene (`measure_nested_quality_and_speed`, an ignored test): the single-item path is
  3.7–5.1× faster at fractional scales and stays at PSNR ≥53 dB / SSIM ≥0.9987 (0.5 and 0.25 are
  exact); multi-item scenes were 0.9–1.1× (not faster, PSNR <50 / SSIM <0.995) and a rotated parent
  was slower at PSNR <45 / SSIM <0.995, hence the exact-only policy (`d458938`).
- **Filter uniforms and bind groups are reused.** Filter passes write one persistent dynamic-offset
  uniform buffer (one aligned slot per pass) and cache bind groups by the views they bind —
  parameters no longer key the cache — aging entries out after a frame (`e641e49`).
- **Redundant clears are gone.** Passes that draw a full-screen quad over the whole target (NV12,
  preview, filter targets) load instead of clearing; only the canvas/composite pass clears
  (`e641e49`).
- **Spare texture pools are capped at 4** each, down from 8 (`e641e49`).
- **`FERROUS_GPU_STATS` is read once** into a `OnceLock`, instead of on every 300-frame stats
  line (`e641e49`).
- **Shader dimensions come from the uniform.** The layer kernels and the filter/matte kernels use
  source and mask sizes passed in the uniform instead of `textureDimensions()` per tap
  (`e641e49`).

### Open
- **Nested scenes with multiple items (or a rotated parent) are still CPU-composed at full canvas
  size and uploaded every frame** (`ferrous-engine/src/lib.rs` `compose_nested`;
  `ferrous-render/src/lib.rs` `compose_transparent`). The single-item bounded/pass-through path
  above removes the common PiP case; a GPU transparent target/pass is still the proper fix for the
  rest.
- **GPU timestamp queries** are resolved, copied, mapped and read every composition although the
  data is only used by the stats dock/perf log. Gate them on a consumer.
- **Idle/stale first frame:** after a long idle, `compose_pipelined` can return the old pending frame
  when a consumer starts. Discard pending when the canvas is skipped.

---

## 3. Capture

### Fixed in 1.1.1
- **WGC rate.** The request was `0.75 / canvas_fps` (80 fps at 60) and is now `1 / canvas_fps`; a
  handler-side fixed schedule accepts ~60 fps at 60/75/90/144/165 Hz instead of quantising to
  37.5/45/48, and drops early frames before the tone-map and copy.
- **Game/window follow.** Automatic game capture searches every 5 s while the captured window is in
  front (1 s otherwise); follow/audio sync run once per 4 ms; resize rebuilds the shared ring only
  after the size settles; window/game CPU readback stops after 2 s unpolled when GPU capture is off;
  failed application-audio starts are retried at most once a second.
- **HDR tone-map** runs only for accepted frames; the source SRV is cached.
- **FFmpeg media** probes the input frame rate and adds `-r canvas_fps` only when the source is
  faster (so a 24/30 fps file is not duplicated to 60); Media Foundation decodes at the file rate but
  publishes on a fixed canvas-rate schedule.
- **Webcams/capture cards** publish at the canvas rate (MF copy/publish skipped for extra frames;
  FFmpeg device output capped when its rate is known higher).
- **Browser sources** stop the screencast and skip decode after 1 s without a poll; the next poll
  restarts it and grabs one fresh frame. Screencast rate is capped at the canvas rate.
- **Application audio** waits on a stop event instead of polling every 200 ms, reuses buffers, and
  skips conversion for silent packets.
- **OBS plugin updates** coalesce into one long-lived worker instead of one OS thread per settings
  change.

### Fixed in 1.1.2
- **Text sources** reload their file on a watcher thread instead of reading it every second on the
  render thread; the render thread only compares an `Arc` pointer (`49919d0`).
- **FramePool is bounded.** A 64 MB byte cap plus a `take_uninit` path for readbacks that overwrite
  every byte; the duplicate FFmpeg pool is gone (see §8).
- **Network media probes are bounded.** `probe_media` adds protocol timeouts (`-rw_timeout 5 s`, plus
  `-timeout`/`-stimeout` for the protocols that take one) for URL inputs; local files keep the old
  argument list (`419e82f`).
- **The looping concat list is reused and cleaned up.** A `.ffconcat` whose contents already match is
  not rewritten, and the list is removed by the last in-process source using it; files that predate
  the process are left alone (`419e82f`).

### Open
- **OBS 33 is rejected by the helper host** (it supports libobs 30–32). On this PC the OBS plugin
  source cannot render at all; the e2e test now skips when the host reports an unsupported version.
  Supporting newer OBS or documenting the supported range is a product decision.

---

## 4. Audio

### Fixed in 1.1.1
- Mixer track/monitor buffers are reused; the monitor no longer receives silence when nothing is
  monitored and its callback does no work on an empty queue.
- Soundboard overlap voices are capped at 16 and decoded PCM at 256 MB (plus the existing clip
  count).
- Application audio and OBS update costs above.
- Idle sources release their mixer channel, so their filters stop processing silence.

### Fixed in 1.1.2
- **Clock-drift correction.** Each input channel targets a 25 ms queue with a 100 ppm correction cap,
  adding or holding one frame only outside a 5 ms deadband, so device/mixer crystal difference no
  longer turns into permanent latency or zero-fill clicks (`dfcc3b7`).
- **Subscriber queues are bounded and visible.** Each output track has 8 chunks (~80 ms) instead of
  the old ~2 s queue; drops are counted instead of silent. Every output track also gets
  `aresample=async=1:first_pts=0` and a single write per 10 ms chunk on the FFmpeg path (`dfcc3b7`,
  `0f19b2a`).
- **VST3 panel no longer holds the audio chain mutex while drawing.** The panel snapshots
  parameters/state under one short lock and draws from the snapshot; edits and state saves take
  short locks of their own, and editor creation is a detached worker with a 5 s deadline
  (`369f7c2`).
- **VST3 per-block allocations are gone.** Parameter queues and per-block bus arrays are reused
  instead of building four `Vec`s and COM wrappers every 10 ms block (`369f7c2`).
- **Device loss is surfaced.** A dead capture stream clears the channel’s active state and records
  the reason (`AudioEngine::failed_streams`), instead of leaving a live-looking silent channel
  (`dfcc3b7`). The app does not yet reopen the stream automatically.
- **The Soundboard pushes no idle silence.** It still ticks and services commands, but only pushes a
  chunk while voices exist or ducking is engaged, so its mixer channel is released when idle
  (`a6a933e`).
- **The monitor accepts any device format.** Every cpal sample format is converted from the mixer’s
  f32, and a mono endpoint gets one downmixed sample per frame instead of dropping a side
  (`cbddbdb`).
- **Capture and monitor callbacks get MMCSS.** Like the mixer, each callback thread registers with
  the Windows “Audio” class on first use (`cbddbdb`).
- **The compressor/limiter has a fast path.** Under the threshold with an instantaneous attack it
  skips `log10`/`powf` and keeps the makeup gain; above the threshold the output is unchanged
  (`cbddbdb`).
- **Input queues are pre-sized** to the 60 ms cap, so the real-time capture callback does not
  allocate (`cbddbdb`).
- **Filter chains are built off the mixer lock.** `AudioChannel::set_filters` prepares the new chain
  and drops the old one outside the lock the mixer takes every 10 ms; every engine/audio call site
  uses it (`ff3574e`).

### Open
- **No mixer watchdog:** a panic in a VST3/filter kills audio for the session.

---

## 5. Output / encoding

### Fixed in 1.1.1
- **Failed outputs are dropped on a worker thread.** Previously a failed stream/recording/replay was
  dropped while holding the outputs lock on the render thread; `Output::drop` can wait the 15 s stop
  grace, freezing composition and the UI.
- **Video clock follows wall time.** `frame_no` advances by missed deadlines, so NVENC timestamps no
  longer drift behind real-time audio after a stall.
- **Live packet queue** is 16 frames (~0.27 s) instead of 240 (~4 s); the live sink times out after
  750 ms instead of 2 s.
- **Live encoder latency:** libx264/libx265 streams use `-tune zerolatency`; NVENC streams skip
  multipass and look-ahead (FFmpeg and in-process).

### Fixed in 1.1.2
- **Live read-ahead is bounded.** Live streams use `-thread_queue_size 32` and a 256-packet muxer
  queue; files and replay keep the deep 1024/4096 queues they need for throughput (`0f19b2a`).
- **Replay save has a deadline.** Saving is polled against a 60 s deadline and killed past it, and
  the joins are bounded so a stuck FFmpeg cannot pin a thread forever (`0f19b2a`).
- **A stalled writer cannot look live forever.** A stalled encoder’s owed frames are capped at 12
  (video jumps to the live edge instead of replaying a long burst), and the audio socket has a 2 s
  write timeout (`0f19b2a`).
- **Startup probe is cached.** The encoder probe is cached by FFmpeg path/size/mtime and GPU name;
  Re-scan forces a fresh probe, so an ordinary launch runs no test encodes (`039c823`).
- **NVENC repeats and tail frames.** A repeated picture re-encodes the last registered input
  resource with a free bitstream slot instead of `CopyResource` into a new frame; `begin` scans all
  three slots instead of only the next one; `ended` flushes pending pictures. Input references are
  released by the output picture’s own timestamp, so B-frames/look-ahead cannot release a texture
  still in use. Headless hardware tests cover 150/150 B-frame runs, pixel-identical repeats and
  advancing real frames (`2e1b261`).
- **The replay buffer uses the live encoder config.** Replay falls in with streams (no look-ahead or
  multipass); its cut points are keyframes, so waiting for future frames would only add delay
  (`ff3574e`).

### Open
- **Output startup order.** Zero-copy start runs on the render thread (~100–500 ms hitch), and audio
  subscription order can leave a small initial A/V offset.
- **Replay MP4 still uses `+faststart`.** The 60 s deadline bounds a stuck save, but a shutdown
  during the final moov rewrite can still leave a file without its index; fragmented MP4 or a
  post-process would be safer.
- **`es_mux` allocates per frame and per 188-byte TS packet**; reuse the adaptation-field buffer.

---

## 6. Ferrous Link

### Fixed in 1.1.1
- Codec scratch buffers are reused; lossless output is proven byte-identical.
- Discovery remembers at most 64 names.
- An idle Scene-target Link no longer keeps its sources alive, composes its scene, or disables
  program pipelining.
- TikTok event/texture caches are bounded (from the earlier pass).

### Fixed in 1.1.2
- **Received audio plays on the video clock.** Audio is scheduled with the pacer’s
  sender→local mapping instead of playing on arrival, so it no longer leads the picture by the
  jitter delay; delay changes ramp at ≤25 ms/s, the queue is bounded at 250 ms/64 chunks, and the
  sink runs on its own thread (`7425bdf`).
- **Jitter recovery is fast.** The delay decays about 4× faster and snaps back to one frame after
  five clean seconds, instead of the old 1 ms/s decay that took minutes (`f72061a`).
- **Per-client budgets and stall detection.** Audio and the hardware stream have separate
  drop-oldest budgets (384 KB audio, 3 MB stream) with the 48 MB cap as a backstop, a 1 s stall
  timeout, and drop counters; a stalled stream can no longer push out audio (`f72061a`).
- **Dead links are detected.** TCP keepalive, a read timeout and an 8 s no-data deadline end a
  vanished session so it can reconnect, instead of showing a frozen frame with `connected` true
  (`f72061a`).
- **One copy per frame.** Frames are moved/copied once rather than 2–3 times, JPEG decoder pools are
  two buffers, the orderer skips a missing sequence after one frame period instead of blocking newer
  frames, and worker/client counts are capped (`f72061a`).
- **A full GPU ring skips one frame** instead of disabling zero-copy for the rest of the session
  (`f72061a`).
- **Link GPU encoder lifecycle.** A Hardware Link starts listening without an encoder; the render
  loop requests one when the first receiver connects, without blocking the UI. Encoders are tagged
  by Link, pruned/retained when a Link is removed or replaced, and dropped on a worker; output
  encoders are untagged and left alone. This also removes the 3 s encoder-start wait from settings
  changes (`76f2a43`).

### Open
- **Link settings changes** still stop every Link and wait up to 500 ms for the port drain on the
  caller. The 3 s encoder wait is gone, and a failed in-process encoder now restarts the Link
  through FFmpeg on a worker (`76f2a43`), but “restart only changed links, off-thread” is not
  complete.
- **Hardware receive is not end-to-end zero-copy** (NV12→BGRA blit + copy into the ring).
- **4 MB socket buffers** add bufferbloat on top of the user-space queue.
- **Pre-auth allocation up to 64 MB** per message is a cheap LAN DoS.

---

## 7. Application / UI

### Fixed in 1.1.1
- The FPS cap no longer sleeps the UI thread; preview notifications ask for a repaint after the
  remaining time.
- The dock layout is serialised only when it changed.
- Settings are written only when changed; the dedup cache is cleared on profile switch.
- `ffmpeg::locate` runs only while the setup window is open.
- fx/gore panel vectors no longer grow on themes where those effects are off.
- TikTok runtime/HTTP/keyring is created lazily; shutdown no longer blocks 10 s.
- GoXLR detection backs off to 30 s after a minute without a device.
- The system monitor is paused unless Stats/Performance is open (wired at launch).
- Sources and failed outputs are dropped off the render thread.

### Fixed in 1.1.2
- **Scene autosaves leave the UI thread.** Edits are deep-compared at 4 Hz (was every frame) and
  written by one coalescing worker; autosaves keep the atomic rename and `.bak` without `sync_all`
  (`ed88b71`). Explicit saves (rename, collection switch, exit) still flush with fsync before
  returning.
- **Setup and preset benchmarks cancel.** Both cancel on close/drop and refuse a concurrent run, so
  a closed window no longer keeps encoding/uploading (`6e90ed0`).
- **OBS import, diagnostics and screenshots run on workers.** OBS import discovers/parses with
  progress and cancel (only the final apply/save is on the UI thread); the diagnostics ZIP and
  screenshots are built off-thread (`6e90ed0`).
- **Docks cache at the sample rate.** Stats, Performance, Mixer and Properties snapshots/rows are
  refreshed at the dock’s sample rate instead of cloned/rebuilt every frame; pad hotkeys and the
  source-projector title are cached until they change (`6e90ed0`).
- **The Petals background is one repeating texture** baked per theme/size/DPI/colour instead of
  thousands of circles per frame (`6410e66`).
- **Failed OBS property reads back off.** A failure is recorded and retried after 5 s (or a
  source-type change) instead of spawning a thread every frame (`6410e66`).
- **GoXLR enumeration runs in the background** on a probe thread, so startup no longer waits for the
  audio stack (`ed88b71`).
- **Link discovery starts on demand.** It starts when Add Source or a Link sender picker opens,
  instead of on every launch (`ed88b71`).
- **Hidden browser docks release their page.** A custom dock hidden for 45 s drops its WebView and
  rebuilds it when shown; the profile (so the sign-in) survives, with a 15 min grace after the page
  opens a sign-in pop-up (`47a1b0f`).
- **Hidden projectors and multiview do no work.** Projector/multiview windows skip engine work and
  uploads while their viewport is minimised or covered, and the whole app stops preview/source work
  when nothing is visible (`47a1b0f`).
- **Button font shrinking lands on a half point**, so nearby dock widths share an egui atlas glyph
  set (`47a1b0f`).
- **Undo and redo are both capped at 100** snapshots; previously only undo was bounded, so redo
  could grow without limit (`47a1b0f`).

### Partly fixed / Open
- **Whole-scene deep compare and clone still run on the UI thread**, now at 4 Hz instead of every
  frame; only the write is off-thread. Add a revision/dirty flag so only saves compare, and avoid
  the clone when nothing changed.
- **An explicit scene save still blocks the UI** on its fsync/`.bak` flush (collection switch,
  rename, exit); debounce it or let the worker finish without waiting.
- **History is still capped by count, not bytes.** Undo and redo are each bounded at 100
  (`47a1b0f`), but a snapshot can carry large VST3 state; cap by bytes or use deltas.
- **WebView2 creation blocks the first frame**; create/prewarm off-thread or show a placeholder.

---

## 8. Core, data and runtime

### Fixed in 1.1.1
- Collection saves keep `Default.json.bak`; crash reports are pruned to five; the Windows version
  resource follows Cargo; dead `default_path` helpers removed.

### Fixed in 1.1.2
- **Frame pools are bounded.** A 64 MB byte cap and a `take_uninit` path for readbacks that overwrite
  every byte; the duplicate FFmpeg pool is gone (`49919d0`).
- **The active log rotates at 10 MB** instead of growing for the whole session (`039c823`).
- **`set_scenes` compares and builds outside the scenes lock** and installs only if the snapshot it
  compared is still current, so a newer update wins (`ff3574e`).
- **`frame_times` and `Laps` bookkeeping only run under `FERROUS_PERF_LOG`**; otherwise the render
  loop skips the ring, the mutex and the per-frame clock reads (`ff3574e`).
- **Stale replay buffers are swept** on a worker at startup: `replay-<pid>` folders of dead
  processes are removed, while the own PID and running PIDs are kept (`ff3574e`).
- **Only the render thread is raised above normal priority**; the compose workers no longer are
  (`ff3574e`).

### Open
- **Startup work on the UI thread:** settings migration/recursive copy, profile/collection parse,
  every plugin DLL load, and monitor enumeration remain synchronous. GoXLR enumeration moved to a
  background probe in 1.1.2. Move the rest after the first frame.
- **`shared.links` lock held across a full scene composition**; snapshot and release.
- **The audio filter config is still deep-compared under the real-time lock** on every sync. The new
  chain is built off-lock (`ff3574e`), but the comparison before it still runs under the lock; use a
  revision/hash.
- **Any video setting change restarts the render thread and drops every source**; keep the source
  cache across restarts and only recreate when canvas/fps/renderer changed.
- **`sync_sources` rebuilds a HashMap and updates audio settings every 250 ms**; update only changed
  items and cache scene-name/item maps.
- **`sync_links`** still stops every Link and waits up to 500 ms per settings change, on the caller
  thread. The encoder wait is gone (`76f2a43`); restart only changed links off-thread is still open.
- **Link discovery maps** are capped on insert to 64 names in `discovery.rs`; confirm the app-side
  registry carries the same on-insert cap rather than pruning only when the UI asks.
- **Temporary concat lists and benchmark temp dirs** can still be left behind on a crash; the concat
  list is now removed on normal drop (`419e82f`).

---

## 9. Cross-cutting Windows/runtime

- **GPU scheduling priority now asks for High first.** `raise_gpu_priority` previously requested class 5
  (“realtime”) and only fell back to high (4); it now requests high first. Realtime is still a
  fallback if high is refused, but the default no longer outranks the game/DWM system-wide. A
  separate realtime opt-in remains a possible product setting. **Fixed (1.1.1).**
- **Timer resolution is raised to 1 ms.** An RAII guard calls `timeBeginPeriod(1)` for the process
  and pairs it on exit, so the 60 fps sleep deadline and the 10 ms audio ticks are not quantised to
  the ~15.6 ms default. **Fixed in 1.1.2** (`039c823`).
- **WGC is delivered at every display refresh, then dropped to the canvas cap.** This is deliberate
  for correct 60 fps sampling on 75/90/144/165 Hz displays (the API interval quantises and
  undersamples); the handler drops early frames before the tone-map and copies. The capture API
  itself still runs at refresh rate. A per-monitor refresh query could reduce deliveries without
  losing frames; otherwise this is the cost of correctness. **Noted.**
- **Link start/stop still blocks the UI thread** for up to 500 ms of sender drain; the 3 s GPU
  encoder wait is gone because the encoder is created on the first client (`76f2a43`). The drain
  and restart-all remain. **Partly fixed.**
- **FFmpeg, obs-host and other children are now in a kill-on-close job object**, assigned at startup,
  so they cannot outlive Ferrous (including after a crash); the browser job nests inside it.
  Assignment failure is logged and the app continues. **Fixed in 1.1.2** (`7264e9b`, `dfea09c`).
- **Saves:** the scene collection is written by a background worker and autosaves skip `sync_all`;
  explicit scene saves still wait for the fsync, and settings still save on the UI thread every 10 s
  (when changed) with fsync. **Partly fixed.**
- **Idle 100 Hz threads:** the Soundboard no longer pushes silence and releases its channel when
  idle; the mixer still runs with no outputs. Park the mixer too. **Partly fixed.**
- **Game capture spawns a search thread every second while no game is running** (now every 5 s while
  a game is captured and in front); use one long-lived search worker. **Partly fixed.**
- **System monitor initialises NVML/PDH after 5 s even when paused**; initialise on first
  activation. **Open.**
- **Encoder probe runs ~20 FFmpeg test encodes every launch**; the result is now cached by FFmpeg
  path/mtime and GPU name, and only Re-scan refreshes it. **Fixed in 1.1.2** (`039c823`).
- **Hidden WebView2 docks drop their page after 45 s** and rebuild when shown, keeping the profile
  and sign-in (15 min grace after the page opens a sign-in pop-up). **Fixed in 1.1.2** (`47a1b0f`).
- **Virtual camera `MFStartup`/`MFShutdown` are balanced** on every path. **Fixed in 1.1.2**
  (`8c0b2bd`).
- **Link has keepalive and a no-data deadline now**, but DNS resolution is still unbounded; a
  vanished peer can block the reader until TCP gives up. **Partly fixed** (`f72061a`).
- **Replay directories from crashed sessions are swept** at startup on a worker. **Fixed in 1.1.2**
  (`ff3574e`).
- **Link discovery** starts when it is needed instead of at launch; a running sender still broadcasts
  a discovery beacon every second. **Partly fixed** (`ed88b71`).
- **Log has a 10 MB rotation cap.** **Fixed in 1.1.2** (`039c823`).
- **TikTok gift-image HTTP client now has 10 s request / 5 s connect timeouts.** **Fixed in 1.1.2**
  (`8c0b2bd`).
- **Only the render thread runs above normal priority**; the compose workers no longer do.
  Background FFmpeg helpers are below normal. **Fixed in 1.1.2** (`ff3574e`).


---

## 10. Priority roadmap

### 1.1.2 status (branch `release/1.1.2`)

The release includes the earlier 1.1.2 work and these later commits:

**Committed on the branch:**
- Vertical GPU NV12 output, preview gating, the non-draining auxiliary composition slot, the source
  projector cache/chunked conversion, and transition scratch reuse (`28cade9`).
- VST3 panel snapshots, short-lock parameter/state saves, reused per-block arrays and a bounded
  editor worker (`369f7c2`).
- Audio clock-drift correction, 80 ms subscriber queues with counted drops, asynchronous output
  resampling, dead-device reporting, and the idle Soundboard fix (`dfcc3b7`, `0f19b2a`, `a6a933e`).
- Link audio scheduled on the video clock (`7425bdf`); separate per-client budgets, faster jitter
  recovery, dead-link detection, one-copy frames, two-buffer JPEG pools, the non-blocking orderer and
  ring-full skip (`f72061a`).
- Live output queues, capped stalled debt, socket write timeout and the replay-save deadline
  (`0f19b2a`).
- NVENC repeat-without-copy, free-slot scanning, tail flush and B-frame input bookkeeping
  (`2e1b261`).
- 1 ms process timer, cached encoder probe, 10 MB log rotation (`039c823`); kill-on-close job object
  (`7264e9b`, `dfea09c`).
- Scene autosave worker, benchmark cancellation, off-thread OBS import/diagnostics/screenshots,
  dock caches, Petals texture, OBS property backoff, background GoXLR probe and lazy Link discovery
  (`ed88b71`, `6410e66`, `6e90ed0`).
- Frame-pool byte cap and the text watcher (`49919d0`); TikTok/vcam/crash fixes (`8c0b2bd`).
- Link GPU encoder lifecycle: created on the first client, tagged by Link, pruned/dropped
  off-thread, and no 3 s encoder wait on settings changes (`76f2a43`).
- Bounded single-item nested scenes (exact pass-through; visible-size composition for one unrotated
  item) with the measured quality/speed test and exact-only policy (`d458938`).
- Filter dynamic-offset UBO and bind-group cache, redundant-clear removal, spare pools capped at 4,
  cached `FERROUS_GPU_STATS`, and shader dimensions from the uniform (`e641e49`).
- Hidden browser docks (45 s) and hidden projector/multiview gating, half-point font shrink, and
  bounded undo/redo (`47a1b0f`).
- Any-format/mono monitor, MMCSS capture/monitor, compressor fast path, pre-sized queues
  (`cbddbdb`).
- Media-probe timeouts and concat-list reuse/cleanup (`419e82f`).
- Scene swap and filter-chain preparation outside their locks, stale replay-buffer sweep,
  `FERROUS_PERF_LOG`-gated frame bookkeeping, render-thread-only priority, and low-latency replay
  encoding (`ff3574e`).
- Clippy fixes for the new helpers and measurement tables (`d94990f`).

**Still open for the next branch:**
- Nested scenes with multiple items/rotated parents on the GPU; idle pending-frame discard;
  timestamp-query gating.
- Output startup order (zero-copy start on the render thread), `es_mux` allocations, initial A/V
  offset, replay `+faststart`.
- Link hardware-receive zero-copy, 4 MB socket buffers, pre-auth cap, restart-only-changed-links.
- Scene revision/dirty flag and UI-thread clone, explicit-save UI flush, history byte cap, WebView2
  warm-up, startup migration/plugin loads, `shared.links` lock across composition, audio-filter
  compare under the lock, `sync_sources` churn, settings fsync, mixer idle loop, NVML lazy init,
  Link discovery registry cap, crash-left concat/benchmark temp files.
- Capture: OBS 33 support.

### 1.1.2 — correctness and hard blockers (original plan)
1. Vertical NV12 output has no producer. **Done** (`28cade9`).
2. VST3 panel must not hold the audio filter mutex; apply params/save state under a short lock.
   **Done for the panel** (`369f7c2`); the engine filter-sync path now builds off the lock too
   (`ff3574e`).
3. Audio clock drift and the silent subscriber-queue drop (A/V sync). **Done** (`dfcc3b7`,
   `0f19b2a`).
4. Link GPU encoder lifecycle (create with clients, remove on disable) and separate audio budget.
   Both **done** (`f72061a`, `76f2a43`).
5. Setup/preset benchmark cancellation; source teardown is already off-thread. **Done**
   (`6e90ed0`).

### 1.1.2 — biggest remaining wins (original plan)
6. Nested scenes on the GPU; auxiliary compositions without draining the program pipeline.
   Auxiliary slot **done** (`28cade9`); single-item bounded/pass-through **done** (`d458938`);
   multi-item/rotated scenes on the GPU **open**.
7. Projector/multiview pipeline fix and source-projector conversion cache. **Done** (`28cade9`).
8. Studio/vertical preview at preview scale; studio double-compose. **Done** (`28cade9`).
9. Link jitter decay, dead-link detection, frame-pool sizes, JPEG ordering. **Done** (`f72061a`).
   Hardware-receive zero-copy **open**.
10. Output `thread_queue_size`, `Job::Repeat` copy, replay-save timeout. Queue and timeout **done**
    (`0f19b2a`); repeat copy **done** (`2e1b261`).
11. UI scene-revision flag, save off the UI thread, stats/perf dock caching, petals texture. Autosave
    off the UI thread, dock caching and petals **done** (`ed88b71`, `6e90ed0`, `6410e66`); scene
    revision flag and explicit-save flush **open**.

### 1.1.3 — polish
- Nested scenes with multiple items/rotated parents on the GPU; discard stale pending frames when
  the canvas is skipped.
- Timestamp-query gating, per-frame lock snapshotting.
- Output startup order: move zero-copy start off the render thread; `es_mux` buffer reuse; replay
  `+faststart`.
- Link hardware-receive zero-copy, restart-only-changed-links off-thread, smaller socket buffers,
  pre-auth allocation cap.
- Concat crash cleanup, OBS 33 support.
- History byte cap, WebView2 warm-up.
- Startup migration/plugin loads off the UI thread, `sync_sources` incremental updates, settings
  save worker, mixer idle park, NVML lazy init, Link discovery registry cap.

---

## 11. Limitations

- “3D engine %” is engine-busy time, not power. The GPU can stay at high clocks even at low
  percentage; `nvidia-smi` showed ~65 W for the idle system with the new build.
- Measurements are on one GPU/display (RTX 4070 Ti SUPER, 1440p HDR). 4K, AMD, Intel and multi-GPU
  Link are not measured here.
- Link, VST3, GoXLR, camera and OBS gains are code/microbenchmark estimates unless noted; those need
  the second PC/hardware.
- The OBS e2e test skips on this PC because libobs 33 is outside the helper host’s supported 30–32
  range; it is not a performance regression.
