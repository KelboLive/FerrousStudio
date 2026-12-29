# Feature brief: browser texture handoff (GPU frames from the browser)

**Status:** **built** as an experimental, off-by-default per-source switch (7cd20ef, b3da707); the spike was
**proven end-to-end 2026-12-28** (phase 2: D3D12 ring + copy + fence; phase 3: 1080p cross-process copy
measured). **Owner decision 2026-12-28: the WebView2 route is chosen** as the GPU handoff path (no CEF
bundle; CDP stays the universal fallback). **Scoped 2026-12-28** from the browser-source perf work. It is
now implemented as the experimental GPU handoff (D7's shared-texture browser host, B6); this brief records
the decisions and what the build had to respect. It replaces the "interim" answers
(JPEG, dedup, auto-size) with the same mechanism OBS uses: the browser paints on the GPU and Ferrous draws
that texture directly. **The CEF OSR spike proved the handoff** (60 fps, non-null varying handles, every
handle opened in-callback via D3D12; CEF's GPU process is D3D12 on this machine) and **phase 2 proved the
full host path** (3-slot D3D12 ring + shared fence, every paint copied in-callback at 60.7 fps;
release-build copy cost 159 µs GPU / 372 µs total in-callback at 801×451, and **161 µs at the real
1920×1080 capture size (phase 3)**, vs a 61.6 µs local baseline) — see
`docs/wip/browser-source-perf-handoff.md` §"CEF spike — handoff PROVEN", §"CEF spike phase 2" and
§"CEF spike phase 3". **The cost-comparison question is now answered** (§"Upload-vs-copy benchmark" +
phase 3): the handoff is **not dearer per frame** than the old CDP path — at 801×451 the GPU costs are
equal (~157–159 µs), and at 1080p the handoff is far cheaper: the measured cross-process copy is **161 µs**
(phase 3, flat vs 801×451) while the old path's CPU→GPU `write_texture` upload scales linearly with
resolution (157→665 µs). The one design correction the spike forces: the host ring/copy/fence must be
**D3D12**, not D3D11 (shape item 3, updated below). The **premultiplied alpha visual diff is proven**
(zero systematic bias, 94% byte-identical edge alpha, 56.96 dB normalized; a premult error would collapse
25+ dB) — see `docs/wip/browser-source-perf-handoff.md` §"CEF spike — premultiplied visual diff PROVEN".
**The WebView2 spike also passed (2026-12-28)**: same-adapter texture handoff via a classic D3D11 frame
pool + cross-API NT-handle open on D3D12, alpha survives, and it hits **CEF parity** on the GPU copy
(159.6 µs vs CEF's 161.4) and total (360.5 vs 353.7 µs) on an idle card, with the same premultiplied
visual gate — see §"WebView2 spike — stage 2 PROVEN" below and
`docs/wip/browser-source-perf-handoff.md` §"WebView2 spike — stage 2". **The owner chose WebView2 over
CEF** (no ~288 MB bundle, same-engine as the CDP path, parity on cost); CEF is no longer the primary
candidate. The build must respect WebView2's **interactive-session** requirement (composition fails as a
service/SYSTEM/session-0) and the per-user **Edge version variance**; CDP remains the fallback for
non-interactive contexts and adapter mismatches.

> The spike logs cited below (`docs/wip/browser-source-perf-handoff.md`, `docs/wip/bench-auto-size-overlay.log`)
> were uncommitted scratch under `docs/wip/` and have been cleaned from the tree; every number they held is
> inlined in this brief, so the §-pointers are to those removed files.
>
> Read with: `docs/GPU-BUDGET.md` (B6 is **measured 2026-12-28** on a clean box; contended unmeasured),
`docs/archive/PIPELINE-REBUILD-BRIEF.md`
§7 and D7, `docs/archive/WINDOWS-GPU-SCHEDULING.md` §5.

## Why this exists (the before, in one paragraph)

A Ferrous browser source is a headless Edge/Chrome driven over the Chrome DevTools Protocol:
`Page.startScreencast` sends a **base64 PNG (or JPEG) of the whole viewport** every time the page
repaints, and a per-source thread decodes it on the CPU to BGRA, which the compositor uploads with
`queue.write_texture`. A transparent overlay (the shape of a TikFinity like counter or gift jar)
stays on the lossless PNG path and pays a full-viewport decode every kept repaint. OBS embeds CEF
and receives the browser's painted GPU texture, paying none of the encode/decode/upload. The CDP
protocol cannot hand over a GPU texture (`docs/archive/PROGRESS.md:1664-1666`), so no CDP setting
removes this; it needs a different browser host.

Grounding for "what happens today" (all paths checked in the tree on 2026-12-28; `browser.rs` line
numbers refreshed after the GPU-handoff build commits shifted it — where a number has drifted, the
symbol name is the anchor):

- **One shared browser**: `SharedBrowser::start` launches the installed Edge/Chrome with
  `--headless=new --remote-debugging-port=0 --mute-audio ...` (`browser.rs:823-869`), started
  suspended and immediately put in a Windows job object (`browser.rs:869-875`, `Job::hold` at
  `1462-1490`): at most 48 processes and `clamp(half the PC's memory, 2 GB, 8 GB)` (`browser.rs:1452`).
  Pages are opened over CDP, stray pages are closed every 5 s (`tidy`, `browser.rs:977`), and pages
  share one browser/GPU process.
- **Capture path**: `Page.startScreencast` is given the capture size as `maxWidth`/`maxHeight` and
  `everyNthFrame = 60/fps` (`browser.rs:744-765`, `1716`, `1840`); the page viewport stays the
  configured `width`x`height` (layout is unchanged by auto-size). Frames arrive base64-encoded;
  identical payloads are skipped before decode; a transparent page stays lossless PNG (custom
  single-pass `PngReader`), a page that proves opaque for 8 frames switches to JPEG q95
  (`browser.rs:1-13`, `OPAQUE_FRAMES_BEFORE_JPEG` at `138`, the switch at `2018`). Each kept frame is
  acknowledged after decode, so slow decode
  throttles the page rather than the render thread (back-pressure).
- **No dirty rectangles**: CDP screencast frames are whole-viewport images; the metadata carries
  viewport/scroll offsets, not a damage rectangle (`browser.rs:574-580`). Row-level upload is
  already recovered on the Ferrous side: `VideoFrame::compare_with` records changed row ranges
  (`frame.rs:164-193`), and the compositor's `write_texture` writes only those rows when it still
  holds a recent picture of the slot (`gpu.rs:5746-5783`).
- **Idle / lifecycle**: after 1 s without a `latest_frame()` poll the source stops the screencast
  and drops incoming frames undecoded; after 30 s it releases its decode buffers; a page that sits
  still gets one snapshot after 3 s; a page owing a picture for 30 s is treated as stuck
  (`browser.rs:1674-1688`, `1708-1779`).
- **Compositor upload**: CPU frames go through `queue.write_texture` into a cached
  `Bgra8Unorm` texture (`gpu.rs:5721-5836`); the path is keyed to skip unchanged pictures, and row
  ranges are used when available.
- **Existing GPU handoff plumbing**: `VideoFrame` already carries
  `gpu: Option<Arc<SharedFrame>>` (`frame.rs:21-24`), where `SharedFrame` is an NT handle to a
  shared D3D11 texture plus its adapter LUID, a keep-alive `guard`, and an optional shared fence
  (`frame.rs:57-83`). WGC publishes frames this way (`wgc.rs:1950-1955`); the engine asks
  `Source::latest_gpu_frame()` and falls back to `Source::latest_frame()` when the compositor
  cannot take a GPU frame or the item's filters need CPU pixels (`ferrous-capture/src/lib.rs:144-151`,
  `ferrous-engine/src/lib.rs:12070-12104`, `12321-12329`); the compositor opens the NT handle on
  its D3D12 device, waits on the shared fence on the GPU, and caches it (`gpu.rs:5513-5559`,
  `5603-5705`). The copy ring (`ferrous-link/src/gpu_ring.rs`, capture `gpu_ring.rs`) and the
  held-surface ring (`gpu_ring.rs:1-20`) are reusable producers for this shape.
- **Blend convention**: the compositor's Normal blend is **straight alpha**
  (`SrcAlpha` / `OneMinusSrcAlpha`, `gpu.rs:907`). CEF's accelerated-paint texture is
  **premultiplied**; OBS draws it with `ONE` / `INVSRCALPHA`
  (`obs-browser-source.cpp:646`, commit `a76b4d8`). A CEF GPU frame therefore needs a
  premultiplied blend state for that layer (a blend-state choice, not an extra pass). The current
  CDP path is straight-alpha PNG.
- **No page audio**: the shared browser is started with `--mute-audio` and the source has no audio
  path. OBS's CEF source can carry page audio. Out of scope here; record as a parity gap.

## What the contained fix already did (context, measured)

The safe interim work is done and stays:

- **Auto-size** captures at 2× the *shown* size when an item is displayed at less than half its
  page size (`scene.rs:210-242`); it only shrinks, never upscales, and passed the 51.6 dB PSNR gate
  (`bbf7ee2`). **OBS-imported browser sources now default to `auto_size: true`**
  (`import_obs.rs:208-211`), matching new sources. Existing imported sources keep their stored
  value, so the way to shrink an existing imported scene is the exposed switch
  **Match capture size to canvas** (`app/src/app/properties.rs:305-306`, added in `ee6c408`).
- **Measured** (`cargo test --release -p ferrous-capture --lib bench_auto_size_overlay --
  --ignored --nocapture` with `FERROUS_CAPTURE_STATS=1`, log in
  `docs/wip/bench-auto-size-overlay.log`): transparent 1920×1080 animated test page, 12 s per arm.
  Both arms delivered 2 frames/s (the headless test page's paint rate; treat the per-frame ratio as
  the result, not the absolute CPU/s):

  | arm | capture | frames/s | decoded/s | decode avg (max) | payload |
  |---|---|---|---|---|---|
  | auto-size off | 1920×1080 | 2 | 2 | 1.17 ms (2.01–2.08) | 125–143 KB/s |
  | auto-size on (shown 400×225) | 800×450 | 2 | 2 | 0.21–0.25 ms (0.40–0.44) | 30–33 KB/s |

  About **4.7× cheaper decode per frame** and **~4.5× less PNG traffic** at the same frame count.
  This is the local harness; the wife's real `decoded/s` and `decode avg` lines from her 2070 Super
  machine are still owed before/after on her scene.
- What it does **not** fix: every kept repaint is still a full-viewport PNG/JPEG encode in
  Chromium, base64 over the DevTools socket, a CPU decode, and a GPU upload. Auto-size scales that
  cost down only when an item is shown small; it does not remove it, and it does nothing for a
  full-screen browser source.

## Options for the handoff

| # | Option | How it works | Cost / risk | Verdict |
|---|---|---|---|---|
| 1 | **CEF offscreen rendering (OSR) with accelerated paint, in a helper process** | A separate Ferrous helper hosts one CEF browser with windowless rendering (`CefWindowInfo::SetAsWindowless`), GPU compositing on. CEF paints offscreen and calls `OnAcceleratedPaint` with a shared NT texture handle (`CefAcceleratedPaintInfo::shared_texture_handle` on current CEF; `obs-browser` opens it with `gs_texture_open_nt_shared`, `browser-client.cpp:339-397`). The host copies the paint into Ferrous's own shared ring and publishes `VideoFrame::from_gpu`. | Bundles a CEF distribution (size, third-party notices, build/packaging); needs a CEF-capable helper (C++ against the official CEF binary, or the `cef` Rust bindings — check accelerated-paint support in the spike); CEF's GPU process chooses its adapter; no consumer fence from CEF (ring copy needed); premultiplied alpha. | **Recommended path** — this is what OBS does, so parity is by construction. |
| 2 | **WebView2 composition target + a capture step** | `ICoreWebView2CompositionController` renders into a DirectComposition visual; capture it with Windows Graphics Capture or a copy from its surface. | No public "give me the surface texture" API for a scene source; a window/visual capture adds a copy and **whether alpha survives is unproven** (`PROGRESS.md:1664-1666`, `BEYOND-OBS.md:230-232`). Advantage: the WebView2 runtime is already on the machine (used by docks). | **Spike PROVEN 2026-12-28** — same-adapter texture handoff works (classic D3D11 pool + cross-API NT-handle open on D3D12), alpha survives, CEF parity on copy cost (159.6 vs 161.4 µs gpu) and total (360.5 vs 353.7 µs), premultiplied visual gate passes. No extra copy beyond the ring. See §"WebView2 spike — stage 2 PROVEN". |
| 3 | **Stay on CDP; improve the CPU path** | Auto-size (done), row-range uploads (already in compositor), identical-frame skip, format switch, fps cap, idle stop. | CDP has no dirty rects (`browser.rs:574-580`); Chromium still encodes and sends whole-viewport images; decode/upload stay. | Safe fallback; cannot reach OBS parity for a full-size animated overlay. |
| 4 | **Frame-paced CDP** (`HeadlessExperimental.beginFrame` with `--enable-begin-frame-control`) | Ask Chromium for a frame exactly on canvas ticks. | Changes cadence, not transport; does not work for every page (`BEYOND-OBS.md:221-232`); fragile flag. | Separate idea; not part of the texture scope. |

## What it becomes (the after) — implementation-ready design

### Shape

1. **A helper process hosts the browser.** New separate program (working name `ferrous-browser-host`, sibling to
   `tools/obs-host`), started only when the GPU path is wanted and the compositor can take shared
   frames. It is the CEF **browser process**; CEF spawns its own renderer/GPU/utility children
   inside the same job object (children inherit a job), so keep the existing safety rules: created
   suspended, held in a job with a process-count cap and a whole-browser memory cap
   (`browser.rs:873-887`, `1378-1388`; `MOST_PROCESSES = 48` and `clamp(half RAM, 2 GB, 8 GB)` must
   be re-checked against CEF's process count — CEF adds a GPU process and possibly more
   utilities). One host process = **one shared browser** for all sources, never two, preserving
   the current page-set/tidy/eviction/patience model. Host profile directory is a per-run temp
   folder like today's (`browser.rs:830-834`), removed on exit.
2. **Control channel.** A local IPC (named pipe or stdio JSON, same bounded-answer style as the
   current CDP client: every wait has a deadline, `ANSWER` 15 s, `browser.rs:64-65`) carrying the
   operations the capture side uses today: open page (url, viewport, fps, CSS, capture size),
   change URL/CSS/size/fps without reopening the page (after the 600 ms `SETTLE`, as now), close
   page, list/close stray pages, query status. DevTools is not needed for rendering; if any
   diagnostic later wants JS evaluation, `ExecuteJavaScript` covers it.
3. **Frame transport: host-owned ring + shared fence.** The host creates a small ring (3 slots) of
   **D3D12** BGRA textures (`B8G8R8A8_UNORM`, premultiplied) created with an NT shared handle and a
   shared **D3D12** fence. *(Spike correction 2026-12-28: CEF's GPU process hands **D3D12** handles —
   D3D12 `OpenSharedHandle` succeeds, D3D11 `OpenSharedResource` returns `0x80070057` E_INVALIDARG —
   so the host must open and copy on a D3D12 device, and its ring/fence are D3D12. A D3D11 device
   cannot open a D3D12 handle and there is no D3D11↔D3D12 `CopyResource`, so `gpu_ring.rs`'s D3D11
   primitives cannot be reused as-is; the host needs a D3D12 ring. This is cleaner than WGC: the
   compositor's `open_shared`/`wait_for_capture` already open on D3D12, a same-API match with no
   cross-API fence question.)* On each `OnAcceleratedPaint` the host opens CEF's handle, copies the
   paint into a free slot with one `CopyResource`, signals the fence, and sends the capture side
   `{slot id, seq, NT handle, fence handle + value, width, height, premultiplied}`. The capture side
   keeps the slot's handle open (or opens it once per ring generation) and publishes
   `VideoFrame::from_gpu(width, height, SharedFrame { id, seq, handle, luid, guard, fence })`; the
   `guard` returns/recycles the slot once the compositor drops the frame (the WGC/compositor pattern).
   `frame_serial` advances only when a new paint is published.
   - **Why a copy, not CEF's handle directly:** CEF gives no "consumer is done" callback for the
     texture it hands over (OBS reopens the handle every paint and draws it later;
     `obs-browser-source.cpp`/`browser-client.cpp:339-397`; its acquire-sync call is commented out
     at `browser-client.cpp:381-382`). Holding CEF's handle could race the next paint. Rule 7.3
     (fences, no reuse before the consumer releases) therefore requires our own ring; the copy is
     one full-frame GPU copy per paint and is part of the B6 measurement.
   - **Bounded, never waiting (§7.1, §7.2):** if no slot is free (consumer stalled), the newest
     paint is dropped rather than waiting on the render thread; the previous frame stays valid.
     The host's callback never blocks on the capture side.
4. **Same adapter, checked before opening.** Pass the compositor's LUID to the source at creation
   (`compositor.adapter_luid()`, `gpu.rs:5493-5500`; `SourceContext` today has ffmpeg/audio/fps/
   notice only, `ferrous-capture/src/lib.rs:120-130`, and `start_config_source` at
   `ferrous-engine/src/lib.rs:12578-12613` creates browser sources). The host creates its **D3D12**
   device on that LUID and must make CEF's GPU process render on it too (force the
   adapter through CEF settings/flags; **verify in the spike** — Chromium's adapter choice is not
   a documented contract). Only publish GPU frames whose LUID matches. If the host cannot be put
   on the compositor's adapter, it must not hand over frames: fall back to the CDP path for that
   source rather than letting `accepts_shared` see a mismatched frame — that function turns
   `shared_ok` off for the whole compositor on one failed open (`gpu.rs:5513-5533`), which would
   also take WGC's shared frames down. That global fallback is existing behaviour; do not rely on
   it for a per-source decision.
5. **Alpha: premultiplied flag.** Add a `premultiplied: bool` (or a small enum) to `VideoFrame` /
   the cached texture so the compositor uses `ONE / OneMinusSrcAlpha` for CEF frames and keeps
   `SrcAlpha / OneMinusSrcAlpha` for CDP/CPU frames (`gpu.rs:901-933`, `5513+`). It is a blend
   state selection per layer; no extra pass. CPU readbacks of a CEF frame are either left
   premultiplied (flag carried) or un-premultiplied once; pick one and test it.
6. **CPU fallback on demand (rule 7.8).** Consumers that need pixels — CPU compositor, nested CPU
   compose, plugin or background-removal filters (`gpu_resident_ok`,
   `ferrous-engine/src/lib.rs:12070-12079`) — call `latest_frame()`, not `latest_gpu_frame()`.
   Mirror WGC's `cpu_wanted` epoch (`wgc.rs:1939-1955`): `latest_frame()` stamps "CPU wanted"; the
   host then copies the newest slot to a staging texture, maps it, and sends BGRA through shared
   memory/pipe continuously while wanted, and stops when GPU-only consumers are polling again.
   `latest_frame()` returns the newest CPU copy without blocking; until one arrives it returns the
   last one (or `None`). A scene that only draws on the GPU must produce **zero** readbacks.
   Alternative considered and rejected: running the CDP source in parallel as the CPU fallback —
   it would double Chromium work for every browser source.
7. **Page behaviour parity.** Keep the externally visible behaviour the CDP source has today:
   - viewport/layout stays `width`×`height`; URL/CSS/size changes settle 600 ms then apply without
     reloading for size-only changes (`SETTLE`, `browser.rs:1208-1209`, `1724-1761`); CSS injection
     same as today;
   - `fps` cap: CEF `SetWindowlessFrameRate(min(source fps, canvas fps))` instead of the
     `everyNthFrame` skip;
   - idle: after 1 s without `poll`/`latest_frame`, tell CEF `WasHidden(true)` / pause paints and
     drop incoming paints; on the next poll resume and request one frame; after 30 s release host
     buffers; quiet page gets one snapshot after 3 s; stuck page after 30 s; crash → retry with the
     existing patience/backoff (`browser.rs:1306-1338`, `1674-1688`); strays closed/tidied; one
     page's crash cannot take the host down without the existing restart path;
   - `Source::pids()` reports host + CEF child processes for per-source CPU/GPU accounting;
   - `Source::set_activity` is not required for the browser (visibility is already expressed by
     polling), but hidden items stop being polled and thus idle by the 1 s rule as today.
8. **Auto-size under CEF (tension, see below).** CDP shrinks the delivered image with
   `maxWidth`/`maxHeight` while the viewport layout stays the page size. CEF OSR paints at the
   windowless view rect, so shrinking the view rect changes the layout. Options:
   - (a) keep the OSR view at the full page size and let the compositor scale the texture — the
     switch does nothing on the GPU path and the texture is full-page VRAM/fill;
   - (b) set the OSR view to the capture size and keep the CSS layout viewport at the page size
     (device scale factor / zoom equivalent), so Chromium rasterises at the capture size while
     laying out exactly as at page size. Must be checked against the existing auto-size quality
     probe (`probe_auto_size_quality`, `browser.rs:3304` and the 51.6 dB / 0.99989 SSIM gate in
     `bbf7ee2`) and against a layout screenshot (fonts, media queries, subpixel text);
   - (c) copy+scale into the ring on the GPU at capture size (one scaling pass, smaller ring VRAM
     and smaller compositor texture, but a GPU pass that B6 would have to count).
   Recommendation: spike (b) first; if parity fails, choose between (a) with honest UI text or
   (c) with measured cost. Do not ship a switch whose note promises capture savings on a path
   where it does nothing.
9. **Failure and escape hatches.** Keep the CDP source as the permanent fallback and default when:
   the host fails to start, CEF cannot share (adapter mismatch, no D3D11/DX12, device loss
   rebuild), or an env escape hatch is set (e.g. `FERROUS_BROWSER_GPU=0` to force CDP, mirroring
   the `FERROUS_CAPTURE_STATS` style). The engine already recreates a dead source and keeps the
   previous picture meanwhile. Log which path each browser source is on.

### What is verified vs what the spike must prove

Verified from code/docs above: the existing NT-handle + shared-fence GPU-frame path in Ferrous,
the CEF shared-handle accelerated-paint mechanism in OBS (`a76b4d8`), premultiplied vs straight
alpha, the absence of dirty rects in CDP, the current idle/format/decode behaviour, and B6's
classification.

Must be proved in a time-boxed spike **before** the full build. **Status after the 2026-12-28 spike**
(`docs/wip/browser-source-perf-handoff.md` §"CEF spike — handoff PROVEN"):

1. **A minimal CEF host** (pinned CEF Windows x64 binary) renders a transparent `data:` page with
   GPU compositing and delivers `OnAcceleratedPaint` with a shared texture handle. **PROVEN**: 293–299
   paints at 60.3 fps, 0 null handles, varying NT handles (CEF pools them → copy in-callback). Handle
   opens on a **D3D12** device (all, S_OK); D3D11 `OpenSharedResource` fails `0x80070057` — CEF's GPU
   process is D3D12 here, so the host opens/copies on D3D12, not D3D11. CEF supplies **no fence**; the
   host's own D3D12 shared fence is the sync (creation is build-time; the API is now fixed).
2. **Open the host's ring texture on the compositor's wgpu D3D12 device** (the existing
   `open_shared` path: `OpenSharedHandle` + LUID check + `wait_for_capture`) and draw it with
   premultiplied blending. **PROVEN end-to-end (phase 2, release build)**: the spike built the full
   host path — a 3-slot shareable D3D12 ring + D3D12 copy queue + shared D3D12 fence — and copied every
   paint in-callback at 60.7 fps with 0 failures (296/296 opened, 296/296 copied). Copy cost (801×451):
   open 171 µs, submit 42 µs, **GPU copy 159 µs mean / 152 p50**, total in-callback **372 µs mean /
   511 p99** (~2.2% of the frame budget on the CEF thread). A slot→slot baseline blit costs 61.6 µs, so
   the CEF cross-process source adds ~97 µs over a local copy. The earlier 457 µs was debug-build +
   poll-loop + contention overhead, not the real copy. **1080p measured (phase 3)**: at the real
   1920×1080 capture size the cross-process copy is **161.4 µs mean / 155 p50 / 204 p99** — flat vs
   801×451 (the copy is overhead-dominated, not pixel-scaling; the phase-2 ~0.9 ms linear estimate was
   refuted). **Cost-comparison answered** (upload-vs-copy benchmark + phase 3,
   `docs/wip/browser-source-perf-handoff.md` §"Upload-vs-copy benchmark" and §"CEF spike phase 3"): the
   handoff is **not dearer per frame** than the old CDP path — at 801×451 the GPU costs are equal (~157 µs
   old `write_texture` upload vs ~159 µs handoff copy), and at 1080p the handoff is far cheaper: the
   measured cross-process copy is 161 µs while the old path's CPU→GPU upload scales linearly with
   resolution (157→320→665 µs). **Premultiplied visual diff PROVEN** (tensions item 6): zero systematic bias, 94% byte-identical edge alpha, normalized compare 56.96 dB at the rounding ceiling — a premult error would collapse 25+ dB.
3. **Adapter selection**: put CEF's GPU process on a specified LUID (or prove on this machine's
   single-GPU setup and identify the flag/behaviour for dual-GPU machines), and verify the
   mismatch fallback. **Deferred**: this machine has one RTX 4070 Ti SUPER (no iGPU), so CEF and our
   device land on it automatically and the successful open proves same-adapter affinity; `--use-
   adapter-luid` can only be verified as *accepted*, not as selecting. Its real test needs dual-GPU
   hardware. Keep the per-source LUID check + CDP fallback.
4. **Exact distribution size, file list and licence/notice requirements** of the pinned CEF
   artifact (the owner's pending download-size decision makes this a gating number, not a detail).
   Research done (official minimal 181 MB download / ~371 MB full; OBS's codec-enabled fork is a
   separate artefact); the shipping posture is an owner decision.
5. **Whether the `cef` Rust bindings expose accelerated paint acceptably**, or whether a small C++
   helper is required (OBS uses C++). **PROVEN usable**: the spike hosted the browser with the Rust
   `cef` 158.1.1 bindings and received accelerated paint; do **not** enable its `accelerated_osr`
   feature (wgpu 30 vs our 31) — copy with our own D3D12 code. A C++ helper remains the lower-API-risk
   alternative, but the Rust route is now demonstrated.
6. **Auto-size option (b)** parity on the existing quality page. **Raster level proven**: DSF 0.4167
   gives an 801×451 raster from a 1920×1080 view in OSR. **Still owed**: layout/font/subpixel parity
   against the 51.6 dB / 0.99989 SSIM gate.
7. **Initial B6 numbers** on the test overlay: per-engine GPU + VRAM with CEF host vs the CDP
   path (see the measurement plan). **Partly measured (phase 2 + phase 3, release build)**: the D3D12 ring +
   copy runs at 60.7 fps with the in-callback handoff at 372 µs mean / 511 p99 (801×451), GPU copy
   159 µs vs a 61.6 µs local baseline — the handoff is cheap. **Cross-process 1080p copy measured (phase 3)**: 161.4 µs at 1920×1080, flat vs 801×451. **Cost-comparison answered** (upload-vs-copy
   benchmark): the handoff is not dearer per frame than the CDP path — equal GPU cost at 801×451
   (~157–159 µs), far cheaper at 1080p (old upload 665 µs vs measured cross-process copy 161 µs). **Still owed**: the
   full five-state table (idle off/on, active, encoding, contended),
   and the end-to-end CDP-vs-host run — which should also capture the old path's missing piece, the CDP
   screencast frame's delivery latency (Chromium PNG encode + base64 wire), so the total gain is a
   measured number rather than "at least 6×"; contended needs the wife's PC.

If items 1–3 fail, the recommended path changes to option 2's spike or stops at the contained fix.
**Items 1 and 3's affinity are proven; item 2's consumption path is proven at the open level** — the
handoff is viable, so the recommended path stands.

### WebView2 spike — stage 2 PROVEN (2026-12-28)

The exploratory alternative to CEF (option 2) was spiked to answer whether WebView2 can hand the same
GPU texture without the ~288 MB CEF bundle. **It can, and it hits CEF parity.** Full detail in
`docs/wip/browser-source-perf-handoff.md` §"WebView2 spike — stage 2".

- **Mechanism:** the frame pool runs on a **classic D3D11 device** (not D3D11On12 — see below); each
  frame's texture is shared via `IDXGIResource1::CreateSharedHandle` (the legacy `GetSharedHandle`
  returns E_INVALIDARG on these textures) and opened directly on the D3D12 compositor device, then
  copied into the 3-slot ring with a shared fence — the same shape as CEF's proven path. 0 open
  failures across 299 frames; `frame.Close()` recycles buffers.
- **The On12 frame-pool route is a dead end (broken Windows bug).** A `Direct3D11CaptureFramePool` on a
  `D3D11On12` device stops delivering frames after exactly `numberOfBuffers` frames and never recycles
  them — confirmed locally (2→2 and 8→8) and matching **microsoft/D3D11On12 issue #20** (open since
  2021, no fix). Always use a classic D3D11 pool; the spike keeps the On12 path behind
  `SPIKE_ON12_POOL=1` for the record only.
- **Copy cost — CEF parity on an idle card** (whole-card util 0–3%, two agreeing runs): gpu copy
  **159.6 µs** vs CEF's **161.4**; total/frame **360.5 µs** vs CEF's **353.7** (within ~2%, inside
  noise); 59.8 fps vs CEF's 60.7. The open step is *not* cheaper for WebView2 (156–161 vs CEF's 151) —
  the NT-handle open carries similar overhead to CEF's cross-process open, so the same-process
  advantage does not show up here.
- **Premultiplied visual gate passes** (same-engine: WebView2 = Edge/Chromium 159 = the reference's
  engine): composite-over-bg **58.67 dB / 0.999977** at bg-32, **55.03 dB / 0.999597** at bg-128;
  normalized RGB 56.96 dB / 0.999976 SSIM; edge-only mean 0.45–0.75/255; side-by-side + amplified diff
  visually identical, no halos or colour shift.
- **Execution-context caveat:** WebView2 composition needs an **interactive desktop session** and fails
  by design as a service / SYSTEM / session-0 / non-interactive context (E_UNEXPECTED at
  `CreateCoreWebView2CompositionController`). Any automated/background run of this spike must run in the
  signed-in user's interactive session.

**Verdict:** WebView2 is a viable alternative to CEF with no bundle cost, at parity on the GPU handoff.
CEF stays the primary candidate (OBS's shape, proven cross-process path); the helper-language / ring
decision (Route A = Rust `cef` host + own D3D12 ring; Route B = separate C++ helper) is now an owner
call with both spikes' clean copy costs and visual gates in.

## GPU budget (binding) and measurement plan

`docs/GPU-BUDGET.md` classifies **B6 browser shared texture** as **measured 2026-12-28** (line 146): the
clean-box A/B is in (the WebView2 host cut browser CPU, held 60 fps, zero BGRA readbacks), and contended
and multi-source cost are still open. Under the **2026-12-28 revision** (real GPU cost, not a ban on
CPU→GPU moves), a needs-proof item is accepted when §3's criteria are met: the idle states stay
flat, frame time and missed frames do not get worse, whole-card load/power/VRAM stay flat or any
rise is named by pass span, bounded and outweighed by the measured CPU/latency gain, and the
feature has a fallback or off switch. The old "every engine flat or fall" gate is retired; the
Windows per-process GPU counter is never the gate (§1, §6).

What can rise: Chromium with GPU compositing under CEF (versus today's headless Edge, which
already runs a GPU process), the host's one `CopyResource` per paint, and drawing from a shared
texture instead of an uploaded one. What falls: PNG/JPEG encode in the browser, base64 over CDP,
CPU decode (1.17 ms per frame at 1920×1080 in our harness; 0.21–0.25 ms auto-sized), and the CPU
`write_texture` upload (`uploads`/`uploaded_rows` counters in `gpu.rs:5756-5832`).

Plan, following `GPU-BUDGET.md` §1, §3 and §6:

- **Five states** (§1): idle preview off; idle preview on; active typical scene with one browser
  source (transparent animated overlay, plus an opaque animated page as a second case, and a
  two-source case); encoding (stream/record); **contended** — a GPU-heavy game + stream/record +
  the overlay, 60 s, recording game average fps, 1% low, output dropped frames, whole-card load
  and the app's CPU. 60 s capture after a 10 s settle, same scene and settings, before (CDP
  full-size) and after (CEF host; also report CDP auto-sized as the safe baseline).
- **Metrics (use the real instruments, not the scheduled-time counter):** per GPU-BUDGET §6,
  §6.1 and §7, judge by **whole-card `nvidia-smi`** (utilization, power draw, clocks; `pmon` while
  the host is active for per-process SM), the app's own **`gpu busy` named spans**
  (`FERROUS_PERF_LOG=1` / Stats dock: `ui`, `compose`, `copy`, `readback`, `nv12`, `preview`,
  `feed`, `other`) plus new spans/counters for the host's ring copy and any readbacks, dedicated
  **VRAM** and total process GPU memory, and frame time / missed frames. Windows' per-process
  `GPU Engine(*)` counter (Task Manager's graph) is **scheduled time**, not load — 52.6 % mean /
  86 % peak while `nvidia-smi` read 2–4 % and the app's passes 0.3–0.8 % (§6), calibrated at
  ~5× unstable and seen above 100 % (§6.1); the `settle.rs` tiny present (2026-12-25) makes
  Task Manager read lower but the counter is still scheduled time and cannot gate the budget.
  It may be recorded as supporting "engine occupied" evidence only, never as the app's
  utilisation. Record the browser's helper pids via `Source::pids()` so the host's usage is
  attributed (`tools/gpu-probe.ps1`, `tools/gpu-engine-sample.ps1`,
  `tools/pipeline-budget.ps1`, `nvidia-smi`).
- **CPU**: process CPU of app + browser/host processes, `FERROUS_CAPTURE_STATS=1` browser lines
  (`decoded/s`, `decode avg`, `KB/s`), plus new counters for GPU frames published / ring copies /
  readbacks (should be 0 on GPU-only scenes).
- **Acceptance** (with the real instruments above, per the revised §3 and default trade caps):
  idle states flat; frame time and missed frames no worse at the same fps and scene; whole-card
  load/power/VRAM flat or lower, or within the default caps (**≤ 2 pp** whole-card load and
  **≤ 5 W** in app-only states, added pass/copy timed in ms/frame, VRAM bounded and stated) and
  outweighed by the measured CPU saving (browser encode/decode/base64 and upload gone on the GPU
  path); contended state keeps the game's average fps and 1% low and the output's dropped frames
  unchanged; `other` does not grow; CPU fallback still matches the GPU picture; CDP fallback
  exists and works. Record the table in the task's Result line and update `docs/GPU-BUDGET.md`
  B6 with the measured result (same format as Q1/L3). If the trade does not pay, redesign or revert.
- **Picture parity**: transparent overlay over a test pattern and over the current CDP capture:
  PSNR/SSIM plus a pixel diff on transparent edges, rounded corners and shadows; opaque page with
  text; animations; CSS transparency; no colour shift and no halos from premultiplication. Keep a
  checked-in visual/test gate next to `probe_auto_size_quality`.
- **Lifecycle tests**: static page → no paints after the snapshot, zero readbacks; hidden source
  idles in ~1 s and resumes; 30 s buffer release; crash/restart with backoff; two sources share one
  host; job kills all on app exit and on crash; same-LUID refusal falls back to CDP with a plain
  log line; compositor device rebuild re-opens textures; CPU compositor/plugin filter gets CPU
  frames.

## Where it would live

| File / area | Change |
|---|---|
| `tools/browser-host` (new helper crate/program) or a C++ helper under `tools/` | CEF init, windowless OSR renderer (`GetViewRect`, `OnPaint`/`OnAcceleratedPaint`, `SetWindowlessFrameRate`, `WasHidden`, resize, CSS/URL updates), D3D12 device on the requested LUID, 3-slot shared ring + D3D12 fence, control IPC, page lifecycle, stray-page tidy. Mirror `tools/obs-host` for how helpers are built, located and spawned. |
| `crates/ferrous-capture/src/browser.rs` | Route browser sources to the GPU host when available; keep the CDP implementation as the fallback; same `Source` trait and `CaptureSize` live handle; add stats/counters and an ignored benchmark comparing CDP vs host. `find_browser()`/`SharedBrowser` stay for the fallback. |
| `crates/ferrous-capture/src/lib.rs` | Extend `SourceContext` with the compositor adapter LUID (or a browser-specific target), create the host path there and in the engine's `start_config_source` (`ferrous-engine/src/lib.rs:12578-12613`); keep `set_gpu_capture` semantics. |
| `crates/ferrous-capture/src/gpu_ring.rs` / `ferrous-link/src/gpu_ring.rs` | **Spike correction:** these primitives are D3D11 (`ID3D11Texture2D`, `ID3D11Fence`) and **cannot be reused as-is** for the CEF host, which must be D3D12 (CEF hands D3D12 handles; D3D11 can't open them). The host needs a D3D12 ring + D3D12 shared fence — either a new D3D12 variant of `Ring`/`HeldRing` or the host's own ring code. The `SharedFrame`/`SharedFence` shapes in `ferrous-core` are API-agnostic (NT handle as `usize`) and stay unchanged. |
| `crates/ferrous-core/src/frame.rs` | Add the premultiplied flag (or blend hint) to `VideoFrame`; keep `SharedFrame`/`SharedFence` unchanged; make `to_bgra`/identity/`compare_with` paths carry it. |
| `crates/ferrous-engine/src/lib.rs` | `item_frame_with` already prefers `latest_gpu_frame()` and falls back on `accepts_gpu_frame`; ensure browser GPU frames are only offered on the compositor's LUID and that CPU-fallback scenes stamp `latest_frame()` (WGC's `cpu_wanted` pattern). |
| `crates/ferrous-render/src/gpu.rs` | Existing `open_shared`/`wait_for_capture`/ring `guard` path is reused; add the premultiplied blend pipeline/state for layers carrying the flag; consider per-frame refusal of a mismatched LUID without globally disabling `shared_ok` if the source-side guard is not enough (measure). |
| `app/src/app/properties.rs` | Switch/note text for "Match capture size to canvas" must stay true on the GPU path (see auto-size tension); plain notice if a browser falls back. |
| Packaging / docs | Helper binary in `tools/package-app.ps1` / installer / `app/src/main.rs` job setup; CEF binaries and notices (`THIRD-PARTY-NOTICES.md`); `CHANGELOG.md`, `docs/GUIDE.md`, `docs/KNOWN-ISSUES.md`, `docs/ARCHITECTURE.md`. |

## Tensions and open questions (decisions needed)

1. **CEF download size vs the pending download-size decision.** The owner already has an open
   decision on download size (~290 MB, GPL FFmpeg ~200 MB). CEF is a Chromium distribution; its
   artifact size must be measured for the pinned build before this is approved (tens to hundreds
   of MB packed, more unpacked — do not quote a number until measured). Options: bundle it (bigger
   installer), download on first use (network, firewall prompts, offline installs), or decline
   CEF and stop at the contained CDP improvements (or try option 2). **Owner decision.**
2. **Licence/notices.** CEF is BSD-3-Clause; the Chromium/third-party licences and any codec
   notices must be shipped and listed (`THIRD-PARTY-NOTICES.md`). If the pinned CEF build carries
   proprietary codecs (OBS's does), confirm redistribution terms before bundling. **Owner/legal
   check.**
3. **Auto-size semantics on the GPU path.** Option (a)/(b)/(c) above; the switch's note currently
   says it "reduces browser capture and decode work". On the GPU path decode is gone, so the text
   and behaviour must be decided together. **Recommended:** prove (b) in the spike; if parity
   fails, show honest text and pick (a) or (c) with measured cost.
4. **Adapter selection.** CEF/Chromium chooses its GPU adapter; forcing the compositor's LUID is
   unverified and dual-GPU laptops could mismatch. **Recommended:** require same-LUID; fall back
   to the CDP path per source on mismatch (never hand a mismatched frame to `accepts_shared`).
5. **The copy cost and B6.** One full-frame GPU copy per paint is the price of obeying rule 7.3
   without CEF's cooperation. If B6 shows GPU usage rising, either reduce (drop copy when the
   consumer is current? copy only dirty rects from CEF's `RectList` — OBS ignores them, we could
   use them for partial updates) or revert. **Measure first.**
6. **Premultiplied alpha correctness — PROVEN 2026-12-28.** A new blend state for CEF layers; the visual
   diff passed on transparent edges/shadows — composite-over-bg 58.67 dB / SSIM 0.999977 at a dark
   background, normalized direct-compare 56.96 dB (rounding ceiling), zero systematic bias, 94%
   byte-identical edge alpha; a premult-read-as-straight error collapses 25+ dB with a −17 LSB bias, so the
   test discriminates (residual light-bg dips are Chromium 158-vs-159 rasterization noise, not alpha
   error; `docs/wip/browser-source-perf-handoff.md` §"CEF spike — premultiplied visual diff PROVEN"). Still
   to decide whether the compositor's layer cache key includes the
   premultiplied flag when a source switches paths (CPU ↔ GPU).
7. **Audio.** CEF can expose page audio (OBS `obs_source_output_audio`); Ferrous browser sources
   are muted today. Out of scope for this change; note in GUIDE/KNOWN-ISSUES only if it becomes
   user-visible.
8. **Dual maintenance.** CDP and the WebView2 host both live in the tree; the CDP path is the fallback
   and must keep working (existing tests cover it). Decide whether the WebView2 host is default on
   Windows when B6 passes, or env/opt-in until the owner has run it on her PC. CEF is not built (the
   owner chose WebView2), so there is no CEF host to maintain.
9. **Helper shape (WebView2).** The spike hosted WebView2 in-process (Rust `webview2-com` + a classic
   D3D11 frame pool + cross-API NT-handle open on D3D12). Decide whether the shipped host stays
   in-process or becomes a separate process behind the job limits; the spike's in-process shape is the
   proven baseline. No C++ helper and no CEF bundle are needed for this route.
10. **Page parity details.** Current CDP path has a quiet-page snapshot at 3 s, a stuck page at
    30 s, and CSS/URL/size live updates; CEF's `OnPaint` (software) is not called when shared
    texture succeeds, so keep the shared path and use `Invalidate`/`SendExternalBeginFrame` only
    if needed. Verify the snapshot/quiet behaviour still produces a first frame for a still page.

## Recommended resolutions (owner chose WebView2 on 2026-12-28)

1. **WebView2 route chosen — build it, keep CDP as the universal fallback.** Both spikes passed at
   parity; the owner picked **WebView2** (no ~288 MB bundle, same Chromium engine as the CDP path,
   parity on cost: gpu 159.6 vs 161.4 µs, total 360.5 vs 353.7 µs). CEF is no longer the primary
   candidate — dropping it also drops the bundle, the licence/notice posture, and the C++/Rust helper
   decision. **B6 is measured 2026-12-28 on a clean box** (RTX 4070 Ti SUPER): the whole-card gate
   passes, recording saves ~half a core of CPU, preview-only is a wash; see the B6 section in
   `docs/wip/browser-source-perf-handoff.md` and the row in `docs/GPU-BUDGET.md`. Still owed before
   ship: the **contended** state (needs the 3900X/2070 Super box) and owner sign-off on the record.
   The **interactive-session + Edge-version** handling is built in (per-source LUID check, CDP
   fallback). The GPU path stays off by default; the CDP path stays default.
2. **Build the WebView2 host behind the existing job limits, keep CDP as the permanent fallback, and
   keep the GPU path off by default.** B6 (2026-12-28) showed a within-cap rise — util +0.2/+0.1 pp,
   VRAM +3/+7 MiB, named `gpu busy` +2.65 ms/s while encoding — outweighed by the recording CPU win.
   That is not "flat or lower", so the default stays off until the owner signs off on the record.
   WebView2 composition needs an **interactive desktop session** (fails as a service/SYSTEM/session-0 by
   design), so the GPU path runs only in the user's session; any non-interactive context, adapter
   mismatch, or failed host falls back to CDP per source — never the compositor's global
   `shared_ok = false` path. Edge/WebView2 version varies per user (spike proven on 159); keep the
   per-source LUID check and the CDP fallback so a machine whose runtime misbehaves degrades safely.
3. **Auto-size:** keep the switch working on the GPU path by proving OSR-at-capture-size with a
   layout-preserving scale in the spike; if that does not clear the existing 51.6 dB gate, keep
   the capture at page size on the GPU path and change the switch note so it no longer claims a
   decode saving it cannot give (and decide whether to hide the switch on that path).
4. **Never offer a shared frame from a different adapter**; per-source fallback to CDP, not the
   compositor's global `shared_ok = false` path.
5. **No audio in this change**; record it as a separate parity item.
6. **Only the owner's approval starts the CEF download/bundling work.** All measurements and
   briefs are local; nothing is merged, pushed, tagged or signed without sign-off.

## Definition of done

- A browser source on Windows is painted by the GPU host and drawn by the compositor from the
  shared texture with **no CDP, base64, PNG/JPEG decode, or CPU upload** on the GPU path; a
  transparent overlay and an opaque animated page look the same as the CDP path (visual diff
  recorded, premultiplied alpha correct).
- Same-LUID is enforced; mismatched or failed hosts fall back to the CDP source; a scene with
  plugin/background-removal filters or the CPU compositor still gets correct CPU frames with zero
  readbacks when only the GPU consumes.
- Lifecycle parity: one shared browser, job limits cover CEF children, strays closed, idle/hidden
  stop and resume within the current timings, quiet-page first frame, crash/restart/patience,
  multi-source, device rebuild; no stray processes on exit.
- **B6 proof** recorded in `docs/GPU-BUDGET.md` (task Result line + table): five states,
  whole-card `nvidia-smi` + `gpu busy` spans + VRAM + frame time + missed frames, before (CDP) vs
  after (host), flat or within the default caps; contended state shows the game's fps/1% low and
  output frames unchanged; CPU decode/upload counters show the saving. The scheduled-time
  `GPU Engine(*)` counter is supporting evidence only (§6).
  **Partially met 2026-12-28**: active + encoding measured on a clean box (whole-card gate passes,
  recording CPU saving recorded, frame time better, missed 0); idle not separately run (off by
  default, so unused = free); **contended unmeasured** — needs the 3900X/2070 Super box.
- Spike results recorded for adapter selection, handle/fence type, artifact size/licence, CEF
  binding choice, and auto-size option.
- `cargo test -p ferrous`, `cargo test -p ferrous-core`, `cargo test -p ferrous-capture`,
  `cargo clippy --workspace --all-targets --locked -- -D warnings`, `cargo fmt --all -- --check`,
  `python tools/check_links.py`, `tools/check-doc-claims.ps1` all pass; helper/packaging scripts
  updated; `CHANGELOG.md`, `docs/GUIDE.md`, `docs/KNOWN-ISSUES.md`, `docs/ARCHITECTURE.md`,
  `THIRD-PARTY-NOTICES.md` accurate; ignored benchmark/test added and listed.
