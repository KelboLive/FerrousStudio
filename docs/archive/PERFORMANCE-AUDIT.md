# Ferrous Studio performance and latency audit

**Date:** 2026-12-01  
**Branch:** `fix/gpu-and-version` (1.1.1)  
**Machine:** Windows 11, NVIDIA RTX 4070 Ti SUPER, 2560×1440 HDR display, 60/144 Hz  
**Method:** `\GPU Engine(*)\Utilization Percentage` per engine, `\GPU Process Memory(*)\Dedicated Usage`,
`nvidia-smi`, per-process CPU-time deltas, `FERROUS_GPU_STATS=1`, and the engine's frame log. This is a
desktop build with optimized codegen, not a release installer.

Status tags: **fixed** = on this branch; **open** = still to do, grouped by priority at the end.

> **Superseded as the status/backlog page (2026-12-09) by [`AUDIT-SUMMARY.md`](AUDIT-SUMMARY.md) and
> its sources** (the 2026-12-08/09 audit: `AUDIT-CPU`, `AUDIT-GPU-PASSES`, `AUDIT-VRAM`,
> `HUNT-PRESENT`, …). The numbers below are the 1.1.1 baseline and stay as recorded. Read them with
> one caveat: they were taken with `\GPU Engine(*)\Utilization Percentage`, which
> [`GPU-BUDGET.md`](../GPU-BUDGET.md) §6/§6.1 now records as **~5x inflated and unstable, and able to
> exceed 100 %** for a single instance (a 3D instance was seen at 164.12 %) — it counts context
> *scheduled* time, not utilisation. Judge the app by `gpu busy` and `nvidia-smi`. The "Open" list
> below is not the current queue; the live list is `AUDIT-SUMMARY.md` §6.

> **See also:** [`PIPELINE-REBUILD-BRIEF.md`](PIPELINE-REBUILD-BRIEF.md) turns the OBS pipeline
> audit into a rebuild backlog (encoder sharing, the canvas→encoder copy, GPU media frames, browser
> frames, compose-at-output-resolution, and the render-side overhead items listed here). When a task
> spans both documents, the brief is the source of truth for the plan and this page is the measured
> baseline.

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

The remaining 60 fps composition cost is the full 2560×1440 compose plus the HDR tone-map, both
required for a 60 fps stream. NVENC runs on its own engine.

---

## 2. Renderer / GPU

### Fixed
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

### Open
- **Nested scenes are CPU-composed at full canvas size and uploaded every frame**
  (`ferrous-engine/src/lib.rs` `compose_nested`; `ferrous-render/src/lib.rs`
  `compose_transparent`). This is the largest remaining structural cost for PiP/scene-in-scene
  layouts. A GPU transparent target/pass is the proper fix.
- **Auxiliary compositions drain the program pipeline.** Multiview and source projectors compose on
  the same renderer after `set_pipelined(false)`, which calls `discard_pending()` and waits for the
  program frame; the next program frame re-primes and composites twice. Live projectors/multiview
  therefore lose the pipelined read-back. Use a dedicated auxiliary renderer/target or a
  non-draining compose path.
- **Source projector does a per-pixel BGRA→RGBA conversion on the render thread every 33 ms**, even
  for a static source. Cache the frame identity and use a chunked conversion or a small GPU pass.
- **Studio mode** composes the program and studio canvases and reads both back in full every frame,
  then CPU-downscales. Render the studio preview at preview size, and gate `studio_on` on a due
  preview.
- **Vertical canvas** is composed every frame when its preview is visible even though the preview is
  published at its cap, and the vertical preview is drawn/published even when `pcfg.vertical` is
  false. Gate on `preview_due`/`pcfg.vertical` and skip the publish on a memo hit.
- **Transitions** blend on the CPU, allocate a full frame per transition frame, rebuild luma/matte
  maps, keep pipelining off, and create/drop the stinger source on the render thread. Reuse scratch
  frames/maps and retire the stinger source off-thread; a GPU transition pass is the larger fix.
- **Vertical FFmpeg outputs that take GPU NV12 never receive a picture.** The vertical renderer is
  never asked to produce NV12, while `v_bgra` is false for NV12-only outputs. Set `vr.set_nv12(...)`
  for such vertical outputs (correctness bug).
- **GPU timestamp queries** are resolved, copied, mapped and read every composition although the
  data is only used by the stats dock/perf log. Gate them on a consumer.
- **GPU filter passes allocate a uniform buffer and bind group per filter per frame**; use a
  persistent dynamic-offset buffer and cached bind groups.
- **Shader `textureDimensions()` per tap** in the multi-tap kernels; pass dimensions in the uniform.
- **Redundant clears in passes that fully overwrite their target.** The NV12 encode's two passes and
  the preview pass no longer clear (2026-12-08, R10/R11 in `wip/perf/AUDIT-RENDER-PIPELINE.md`; each
  has a fill-and-check or geometry proof). Filter targets still do; that audit's R10 status is the
  authority for what is left.
- **Spare texture pools** (`spare`, `spare_yuv`) hold up to 8 full-size textures each for the session
  and are never trimmed.
- **Idle/stale first frame:** after a long idle, `compose_pipelined` can return the old pending frame
  when a consumer starts. Discard pending when the canvas is skipped.
- **`FERROUS_GPU_STATS` is looked up from the environment every composition**; cache it.

---

## 3. Capture

### Fixed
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

### Open
- **OBS 33 is rejected by the helper host** (it supports libobs 30–32). On this PC the OBS plugin
  source cannot render at all; the e2e test now skips when the host reports an unsupported version.
  Supporting newer OBS or documenting the supported range is a product decision.
- **Text sources read their file every second on the render thread** (`ferrous-capture/src/text.rs`);
  move the reload to a watcher thread and take `Text` off the “starts instantly” path.
- **Media probe has no network timeout.** `probe_media` runs a second `ffmpeg -i` without
  `-rw_timeout`; a bad URL can park a start thread for a long time.
- **`loop_list` rewrites a 5000-entry `.ffconcat` per start** and leaves the temp file.
- **FramePool** has no byte cap and zero-fills every fresh buffer; readers overwrite it anyway.

---

## 4. Audio

### Fixed
- Mixer track/monitor buffers are reused; the monitor no longer receives silence when nothing is
  monitored and its callback does no work on an empty queue.
- Soundboard overlap voices are capped at 16 and decoded PCM at 256 MB (plus the existing clip
  count).
- Application audio and OBS update costs above.
- Idle sources release their mixer channel, so their filters stop processing silence.

### Open
- **No clock-drift correction between capture and mixer.** The 60 ms queue cap becomes a permanent
  60 ms latency (or periodic zero-fill clicks) as device crystals drift. Add a target-depth
  correction (±100 ppm resampler or sample add/drop).
- **Subscriber queue drops silently.** Each output track has a 200-chunk (~2 s) queue and `try_send`
  throws away chunks when full; there are no timestamps and no A/V resync. Shrink the queue, count
  drops, and/or use `aresample=async`.
- **VST3 UI holds the audio chain mutex while drawing** (`app/src/vst3_ui.rs`), blocking the 10 ms
  mixer for a UI frame; `params()`, `save_state()` and editor opening all happen under it.
- **VST3 load/unload happens under the audio filter lock** on the UI/render thread
  (`ferrous-audio/src/filters.rs` `FilterChain::set`), causing audio gaps and UI stalls.
- **VST3 `process_block` allocates four Vecs and COM wrappers per 10 ms block**; reuse them.
- **Device loss is only logged.** A default-device change/unplug leaves a dead stream and an
  “active” channel; rebuild the stream or clear the channel and surface an error.
- **Monitor requires F32 and mishandles mono devices**; use cpal conversion and one sample per frame
  on mono.
- **Capture/monitor threads are not MMCSS-boosted** (only the mixer is); under a busy encode they can
  be scheduled late.
- **Soundboard pushes 10 ms of silence every tick** even when idle, keeping its channel active and
  filtered.
- **Compressor/limiter computes `log10`/`powf` per frame even with no reduction**; add the
  under-threshold fast path.
- **No mixer watchdog:** a panic in a VST3/filter kills audio for the session.

---

## 5. Output / encoding

### Fixed
- **Failed outputs are dropped on a worker thread.** Previously a failed stream/recording/replay was
  dropped while holding the outputs lock on the render thread; `Output::drop` can wait the 15 s stop
  grace, freezing composition and the UI.
- **Video clock follows wall time.** `frame_no` advances by missed deadlines, so NVENC timestamps no
  longer drift behind real-time audio after a stall.
- **Live packet queue** is 16 frames (~0.27 s) instead of 240 (~4 s); the live sink times out after
  750 ms instead of 2 s.
- **Live encoder latency:** libx264/libx265 streams use `-tune zerolatency`; NVENC streams skip
  multipass and look-ahead (FFmpeg and in-process).

### Open
- **`-thread_queue_size 1024`** lets FFmpeg read up to 1024 raw frames ahead; use 8–32 for live.
- **`Job::Repeat` copies the whole NV12 frame** before re-encoding a repeated frame; encode the last
  registered resource instead, and do not `Flush` every frame.
- **Replay save has no timeout**; a stuck FFmpeg can leak a thread. MP4 `+faststart` can be killed
  mid-rewrite on shutdown (use fragmented MP4 or post-process).
- **Audio queue drops / no timestamps** (see audio).
- **Zero-copy start runs on the render thread** (~100–500 ms hitch), and audio subscription order can
  leave a small initial A/V offset.
- **Raw/FFmpeg path has no write timeout** and an unbounded `owed` count; a stalled writer looks
  live. Cap and surface it.
- **NVENC tail frames can be lost** when the sink refuses a packet (`ended` skips `flush`).
- **Replay buffer uses record-quality settings** (look-ahead/multipass) although it is live-ish; use
  low-latency settings.
- **`es_mux` allocates per frame and per 188-byte TS packet**; reuse the adaptation-field buffer.
- **NVENC `begin` checks only the next slot**, skipping a free slot and forcing repeats.
- **Startup probe runs FFmpeg synchronously** on the first output start; cache the result.

---

## 6. Ferrous Link

### Fixed
- Codec scratch buffers are reused; lossless output is proven byte-identical.
- Discovery remembers at most 64 names.
- An idle Scene-target Link no longer keeps its sources alive, composes its scene, or disables
  program pipelining.
- TikTok event/texture caches are bounded (from the earlier pass).

### Open
- **The GPU encoder for a Hardware Link is never stopped when the Link is removed/disabled.** It
  keeps an NVENC session and textures; repeated toggles can exhaust encoder sessions. Add encoder
  removal/tagging and only create it when a client connects.
- **Per-client queue is 48 MB for video, audio and hardware stream together**; audio shares the
  FIFO and can be minutes behind. Separate audio/stream budgets with drop-oldest.
- **Jitter delay ratchets up quickly and decays 1 ms/s** (up to 150 ms for minutes). Decay faster.
- **Audio is not time-aligned with video** (video is delayed by the pacer; audio plays immediately).
- **No dead-link detection after the handshake** (no keepalive/read timeout); a Wi-Fi drop can show
  a frozen frame with `connected` true.
- **Receiver copies each frame 2–3 times**; the JPEG decoder pools can retain ~384 MB at 1080p
  (8 workers × 6 frames).
- **JPEG fan-out is head-of-line blocked by the orderer**; one slow worker stalls newer frames.
- **One full ring permanently disables GPU zero-copy**; treat “no free slot” as skip, not failure.
- **Hardware receive is not end-to-end zero-copy** (NV12→BGRA blit + copy into the ring).
- **Link settings changes stall the caller** and restart all links; do start/stop off-thread and
  restart only changed links.
- **4 MB socket buffers** add bufferbloat on top of the user-space queue.
- **Pre-auth allocation up to 64 MB** per message is a cheap LAN DoS.

---

## 7. Application / UI

### Fixed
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

### Open
- **VST3 panel audio-mutex** (see audio).
- **Whole-scene deep compare/clone per frame** (`engine.set_scenes`, `save_scenes_if_changed`,
  history every 150 ms). Use a revision/dirty flag and compare only for saves.
- **Scene switch writes the whole collection with fsync + `.bak` copy on the UI thread** within 2 s.
  Debounce on settled edits and/or write from a worker; skip `sync_all` for autosaves.
- **Setup benchmark cannot be cancelled** and keeps encoding/uploading after its window closes; a
  second run can start concurrently. Add the cancel flag used by presets and set it on close.
- **Preset benchmark cancel is only the button**; closing the window leaves it running.
- **OBS import, diagnostics ZIP and screenshots run on the UI thread**; move to workers.
- **Stats/Performance docks clone engine status/sysmon maps and rebuild strings/geometry every
  frame**, even though sysmon updates at 1 Hz; cache at the sample rate and reuse geometry.
- **Mixer dock rebuilds channel groups/rows/monitor maps every frame**; read `ch.monitor()` directly
  and rebuild only on change.
- **Petals theme draws thousands of circles per frame** (dot grid outside the motion gate); bake a
  texture or draw only on resize.
- **OBS plugin properties retries every frame on failure** (thread-spawn storm); record failures with
  a backoff.
- **History can hold ~200 full scene copies** (undo + redo + base + saved) including VST3 state;
  cap by bytes or use deltas.
- **WebView2 creation blocks the first frame**; create/prewarm off-thread or show a placeholder.
- **Projectors** redraw extra immediate viewports on every main repaint; skip when minimised/occluded.
- **Font atlas**: fractional shrink sizes in buttons create a new font size per dock width; round the
  size or ellipsize.
- **Remote/hotkeys** clone status/config and the pad hotkey list every frame; cache on change.

---

## 8. Core, data and runtime

### Fixed
- Collection saves keep `Default.json.bak`; crash reports are pruned to five; the Windows version
  resource follows Cargo; dead `default_path` helpers removed.

### Open
- **Startup work on the UI thread:** settings migration/recursive copy, profile/collection parse,
  every plugin DLL load, GoXLR enumeration, monitor enumeration. Move to a background thread after
  the first frame.
- **`FramePool`** has no byte cap and zero-fills fresh buffers.
- **`shared.links` lock held across a full scene composition**; snapshot and release.
- **Audio filter chain is deep-compared under the real-time lock** on every sync; use a revision/hash.
- **`set_scenes` deep-compares under the scenes lock** every UI frame.
- **Any video setting change restarts the render thread and drops every source**; keep the source
  cache across restarts and only recreate when canvas/fps/renderer changed.
- **`frame_times`/`Laps` bookkeeping runs every frame** although the app never reads it; gate on the
  perf log/frame graph.
- **`sync_sources` rebuilds a HashMap and updates audio settings every 250 ms**; update only changed
  items and cache scene-name/item maps.
- **`sync_links` waits up to 500 ms per settings change and 3 s per GPU encoder**, on the UI thread.
- **Link discovery `seen`/registry maps** are only pruned when the UI asks; cap on insert.
- **Log file has no size cap** during a long session; rotate by size.
- **Temporary concat files and benchmark temp dirs** can be left behind on a crash.

---

## 9. Cross-cutting Windows/runtime

- **GPU scheduling priority now asks for High first.** `raise_gpu_priority` previously requested class 5
  (“realtime”) and only fell back to high (4); it now requests high first. Realtime is still a
  fallback if high is refused, but the default no longer outranks the game/DWM system-wide. A
  separate realtime opt-in remains a possible product setting.
- **No timer-resolution request.** The render loop sleeps to a 60 fps deadline and the audio and
  soundboard loops sleep 10 ms, but Windows defaults to ~15.6 ms sleep granularity, so frames/ticks
  can bunch and the render loop counts missed deadlines. Call `timeBeginPeriod(1)` while
  streaming/recording (and end it on stop) or use high-resolution waitable timers. **Open.**
- **WGC is delivered at every display refresh, then dropped to the canvas cap.** This is deliberate
  for correct 60 fps sampling on 75/90/144/165 Hz displays (the API interval quantises and
  undersamples); the handler drops early frames before the tone-map and copies. The capture API
  itself still runs at refresh rate. A per-monitor refresh query could reduce deliveries without
  losing frames; otherwise this is the cost of correctness. **Noted.**
- **Link start/stop blocks the UI thread** for up to 500 ms of sender drain plus up to 3 s waiting
  for a GPU encoder; do it on a worker and publish readiness. **Open.**
- **FFmpeg and obs-host children are not in a kill-on-close job object** (the browser is). Exit can
  freeze on a 15 s output stop, and a fast exit can orphan FFmpeg/obs-host. Add job objects and a
  short exit grace. **Open.**
- **Saves fsync on the UI thread** every 2 s while editing (scene) and every 10 s (settings); move to
  a background writer and skip `sync_all` for autosaves. **Open.**
- **Idle 100 Hz threads:** the soundboard ticks every 10 ms with no voices and the mixer runs with no
  outputs; park them. **Open.**
- **Game capture spawns a search thread every second while no game is running** (now every 5 s while
  a game is captured and in front); use one long-lived search worker. **Partly fixed.**
- **System monitor initialises NVML/PDH after 5 s even when paused**; initialise on first
  activation. **Open.**
- **Encoder probe runs ~20 FFmpeg test encodes every launch**; cache by FFmpeg path/GPU. **Open.**
- **Hidden WebView2 docks keep their Chromium processes**; suspend/drop after a hidden timeout.
  **Open.**
- **Virtual camera `MFStartup` is not balanced by `MFShutdown`** on stop. **Open.**
- **Link has no keepalive/read timeout after the handshake** and DNS is unbounded; a vanished peer
  can block a reader until TCP gives up. **Open.**
- **Replay directories from crashed sessions are never swept** at startup. **Open.**
- **Link discovery starts at launch and sender beacons run continuously**; start lazily. **Open.**
- **Log has no size cap during a session.** **Open.**
- **TikTok gift-image HTTP client has no timeout.** **Open.**
- **Compose workers are all above-normal priority**; raise only the render thread. **Open.**


---

## 10. Priority roadmap

### 1.1.2 — correctness and hard blockers
1. Vertical NV12 output has no producer.
2. VST3 panel must not hold the audio filter mutex; apply params/save state under a short lock.
3. Audio clock drift and the silent subscriber-queue drop (A/V sync).
4. Link GPU encoder lifecycle (create with clients, remove on disable) and separate audio budget.
5. Setup/preset benchmark cancellation; source teardown is already off-thread.

### 1.1.2 — biggest remaining wins
6. Nested scenes on the GPU; auxiliary compositions without draining the program pipeline.
7. Projector/multiview pipeline fix and source-projector conversion cache.
8. Studio/vertical preview at preview scale; studio double-compose.
9. Link jitter decay, dead-link detection, frame-pool sizes, JPEG ordering.
10. Output `thread_queue_size`, `Job::Repeat` copy, replay-save timeout.
11. UI scene-revision flag, save off the UI thread, stats/perf dock caching, petals texture.

### 1.1.3 — polish
- GPU filter UBO/bind-group cache, shader dimension uniforms, redundant clears, spare-pool trim.
- Timestamp-query gating, frame_times/Laps gating, per-frame lock snapshotting.
- Text source watcher, media probe timeout, concat temp cleanup, history byte cap, WebView2 warm-up.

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
