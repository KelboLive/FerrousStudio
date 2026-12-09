# The OBS GPU/CPU budget catalogue

> **Ported from `main` (`2c4bbc8`), 2026-12-09.** The OBS side of the catalogue does not age; the
> "Ferrous" column and its done/partial/missing statuses are a snapshot at `15d7601`. Statuses that
> have moved since: rows 1.1, 4.5 and 5.x (a copy and a video-processor pass per encoder) are now
> group-shared by B1 (`ferrous-nvenc/src/fabric.rs`); preview hands the shell a shared texture
> instead of CPU pixels and multiview publishes one GPU sheet; E2 removed the
> 4K-canvas-behind-1080p case; vertical demand is gated. Its adoption ranking (§9) overlaps `AUDIT-SUMMARY.md` §1, which is
> authoritative for what to do next, and `PIPELINE-REBUILD-BRIEF.md`, the plan of record. This
> document stays the OBS-side itemisation those two cite.

**Scope:** every mechanism OBS Studio uses to keep per-frame GPU and CPU work down, read from the
`31.0.0` source tag, with the parts of `32.0.0` that touch this document diffed against it. Each
mechanism is marked with what it saves, whether Ferrous has it, what adopting it would buy, and what
it would risk.

**Companions:** [OBS-RENDERING.md](OBS-RENDERING.md) (the narrative), [STREAM-PATH.md](STREAM-PATH.md)
(copy costs and NVENC settings, measured), [TEXTURE-FIRST-FRAME.md](TEXTURE-FIRST-FRAME.md) (the
proposed frame representation), [PERFORMANCE-AUDIT.md](PERFORMANCE-AUDIT.md) (Ferrous's own costs).

**Siblings on `perf/gpu-budget`:** [SOURCE-GPU-COST.md](SOURCE-GPU-COST.md) measures what each capture
source costs today, and [WINDOWS-GPU-SCHEDULING.md](WINDOWS-GPU-SCHEDULING.md) goes deeper on §7 here
(scheduling classes, HAGS, capture rate, measurement traps). This document is the OBS-side catalogue;
those are the measurement and OS-side ones.

This document does not repeat those; it is the itemised list they summarise. Nothing here is copied
code: OBS is GPL-2.0-or-later and every entry is a description of a technique plus a source link.

---

## 0. How to read this

### 0.1 Status legend

| Status | Meaning |
|---|---|
| **done** | Ferrous has an equivalent mechanism, or a strictly better one. No work. |
| **partial** | Something equivalent exists but with a named gap; the row says what is missing. |
| **missing** | Ferrous has no equivalent. The row is a candidate. |
| **n/a** | The mechanism exists to solve a problem Ferrous's architecture does not have (or must not have). The reason is given; do not "fix" these. |

### 0.2 Evidence markers

| Marker | Meaning |
|---|---|
| *(est.)* | A number derived from measured bandwidth or pass counts in [STREAM-PATH.md](STREAM-PATH.md) §4, not measured for this row. |
| † | Inferred from reading the OBS/Ferrous source, not measured on hardware. |
| ‡ | Documented by OBS or a vendor, not verified against source here. |
| **unverified** | The row's claim depends on something this pass did not check. |

### 0.3 Impact and risk

Impact is per 1080p60 frame unless stated, and is about **GPU time, GPU bandwidth, PCIe traffic,
CPU time and latency** — not only fps: Ferrous is already 3–5× faster than real time on the encode
side ([STREAM-PATH.md](STREAM-PATH.md) §4.2), so most remaining wins are contention and latency wins.

Risk is about **correctness** (colour, alpha, timing, bit-exactness) and **maintenance**, not about
whether the code is hard to write.

### 0.4 Ferrous baseline

Everything below refers to branch `perf/obs-render` at `15d7601`. Where a row says "Ferrous", the
evidence is a file and function in this tree. The tree's own claims are cross-checked against
[STREAM-PATH.md](STREAM-PATH.md) and the code, not taken from the older summary tables.

The three structural facts that decide most rows:

1. A composed picture is a **CPU BGRA `VideoFrame`**, with `nv12`, `gpu` and `src_nv12` as optional
   extra views (`crates/ferrous-core/src/frame.rs`). A frame that exists only on the GPU cannot be
   the program picture.
2. The compositor is **one canvas pass with N draw calls** (`GpuCompositor::record`,
   `crates/ferrous-render/src/gpu.rs`), not N passes. That is already better than a naive pipeline.
3. Consumers are **in-process NVENC** (its own D3D11 device + shared BGRA slots) and **FFmpeg
   subprocesses** (bytes over a pipe), with Link and the virtual camera as extra byte consumers.

---

## 1. Render loop

OBS's loop: `update_active_states` → `gs_begin_frame` → tick sources → render every mix → render
every display → run graphics tasks → sleep to the frame deadline
([obs-video.c:1097 `obs_graphics_thread_loop`](https://github.com/obsproject/obs-studio/blob/31.0.0/libobs/obs-video.c#L1097)).

| # | Mechanism | OBS source | What it saves | Ferrous | Expected impact | Risk |
|---|---|---|---|---|---|---|
| 1.1 | **One composite per tick, all consumers read it.** Outputs register on a mix; stream/record/replay encoders attach to the same `video_t` frame instead of asking the scene again. | [obs-video.c:916 `output_frames`](https://github.com/obsproject/obs-studio/blob/31.0.0/libobs/obs-video.c#L916), [obs-encoder.c:1068 `obs_encoder_set_video`](https://github.com/obsproject/obs-studio/blob/31.0.0/libobs/obs-encoder.c#L1068) | N consumers → 1 scene render | **partial** — one canvas per frame, and the memo/`main_idle` can skip it entirely (`engine/lib.rs:3154`). But FFmpeg outputs consume bytes, so "one render" still means one readback per view kind; and each in-process encoder pays its own canvas copy + BGRA→NV12 blit (`nvenc/encoder.rs:185-260`). | Removes the remaining per-consumer GPU passes, not the render. | M |
| 1.2 | **Mix reuse.** A second mix with the same view, colour space and base size reuses the previous mix's `render_texture` with a single blit instead of re-rendering the scene. | [obs-video.c:134 `can_reuse_mix_texture`](https://github.com/obsproject/obs-studio/blob/31.0.0/libobs/obs-video.c#L134), [obs-video.c:156 `draw_mix_texture`](https://github.com/obsproject/obs-studio/blob/31.0.0/libobs/obs-video.c#L156) | A whole scene evaluation per duplicate mix (encoder-only mix from `maybe_set_up_gpu_rescale`) | **n/a** — Ferrous creates no per-encoder mixes. The equivalent saving is done differently: one NV12 conversion per **geometry**, shared by every consumer that wants it (`GpuCompositor::convert_nv12_for`, `gpu.rs:364`). | — | — |
| 1.3 | **Output scale skipped when output == canvas.** `render_output_texture` returns the canvas texture unchanged; the scale pass and its texture are never touched. | [obs-video.c:268 `render_output_texture`](https://github.com/obsproject/obs-studio/blob/31.0.0/libobs/obs-video.c#L268), guard at [L274](https://github.com/obsproject/obs-studio/blob/31.0.0/libobs/obs-video.c#L274) | 1 full-frame pass + 1 texture | **done** — there is no output texture; the NV12 conversion renders straight at the output geometry (`gpu.rs:3814 Nv12Pass`). Equal size = 2 plane passes, no scale. | Already banked. | — |
| 1.4 | **Late frames are duplicated, never caught up.** `video_sleep` advances the clock by whole intervals and records `count`; the graphics thread renders once. `queue_frame` duplicates the last texture when the pool is empty or `count > 1`. | [obs-video.c:805 `video_sleep`](https://github.com/obsproject/obs-studio/blob/31.0.0/libobs/obs-video.c#L805), [obs-video.c:440 `queue_frame`](https://github.com/obsproject/obs-studio/blob/31.0.0/libobs/obs-video.c#L440) | Burst rendering after a stall; encoder timing stays CFR | **done** (encoder side) — the engine skips ahead rather than bursting (`engine/lib.rs:2714`), and when no slot is free the NVENC worker encodes a *repeat* with the next PTS (`nvenc/encoder.rs:458-500`, `Job::Repeat`). | Correct timestamps without a graphics-side fan-out. | — |
| 1.5 | **Present gating.** The display asks `gs_is_present_ready()`; on D3D11 that is `WaitForSingleObject(frameLatencyWaitableObject, 0)`. If the compositor is behind, OBS skips the whole present (and its draw callbacks) for that tick. | [obs-display.c:187](https://github.com/obsproject/obs-studio/blob/31.0.0/libobs/obs-display.c#L187), [d3d11-subsystem.cpp:2305 `device_is_present_ready`](https://github.com/obsproject/obs-studio/blob/31.0.0/libobs-d3d11/d3d11-subsystem.cpp#L2305) | A blocking `Present` on the graphics thread; UI work queued behind it | **missing** — the preview is an egui/wgpu surface with no waitable-object gate and no `Present` readiness check. | One stalled present stalls the frame clock (all outputs), not just the preview. Latency spikes under DWM load or when the window is occluded. | L–M |
| 1.6 | **Display disabled when preview is off / minimised / in the tray.** `obs_display_set_enabled(false)` makes `render_display` return before any draw; the scene composite is *not* skipped. | [obs-display.c:232](https://github.com/obsproject/obs-studio/blob/31.0.0/libobs/obs-display.c#L232), [obs-display.c:271 `obs_display_set_enabled`](https://github.com/obsproject/obs-studio/blob/31.0.0/libobs/obs-display.c#L271), [window-basic-main.cpp:8365 `EnablePreviewDisplay`](https://github.com/obsproject/obs-studio/blob/31.0.0/UI/window-basic-main.cpp#L8365), minimise at [L4923](https://github.com/obsproject/obs-studio/blob/31.0.0/UI/window-basic-main.cpp#L4923) | The preview blit + present + UI overlays (not the scene) | **partial** — preview passes are gated by "due and shown" (`engine/lib.rs:3684`), and hidden projectors/multiview stop engine work, but there is no single "window is not visible → stop the preview surface" switch; whether a minimised window still requests preview work depends on the app's visibility gating (**unverified**). | Saves preview passes when the window is hidden. | L |
| 1.7 | **Preview is a blit of the canvas**, not a second render. `obs_render_main_texture_src_color_only` draws one sprite from `render_texture` into the preview viewport. Studio Mode is the exception (see 8.4). | [obs.c:2036 `obs_render_main_texture_internal`](https://github.com/obsproject/obs-studio/blob/31.0.0/libobs/obs.c#L2036), [window-basic-main.cpp:4310](https://github.com/obsproject/obs-studio/blob/31.0.0/UI/window-basic-main.cpp#L4310) | A whole scene evaluation per display | **done** — `PreviewPass` draws a preview-sized RGBA copy that egui samples (`gpu.rs:3258`), handed out with no readback on the compositor's device (`gpu.rs:406 window_preview`). | Already banked; Ferrous's version is smaller than OBS's full-canvas viewport blit. | — |
| 1.8 | **`gs_begin_frame` / `gs_flush` are used as a submission boundary**, not a sync point: `gs_flush` is `ID3D11DeviceContext::Flush` (submit, do not wait) before handing textures to the GPU encode thread. | [obs-video.c:1108](https://github.com/obsproject/obs-studio/blob/31.0.0/libobs/obs-video.c#L1108), [obs-video.c:559](https://github.com/obsproject/obs-studio/blob/31.0.0/libobs/obs-video.c#L559), [d3d11-subsystem.cpp:2336 `device_flush`](https://github.com/obsproject/obs-studio/blob/31.0.0/libobs-d3d11/d3d11-subsystem.cpp#L2336) | A full pipeline drain per encoder; it lets the encode thread start early | **n/a** — wgpu submits per `queue.submit`; the encoder path uses explicit shared fences, which is stronger than `Flush` (it can wait on the right thing). | — | — |
| 1.9 | **Two staging sets, map the previous frame.** Raw-video outputs alternate `copy_surfaces[cur/prev]`; `download_frame` maps the surface staged *last* tick, so the map never waits for this tick's copy. | [obs-internal.h:49 `NUM_TEXTURES 2`](https://github.com/obsproject/obs-studio/blob/31.0.0/libobs/obs-internal.h#L49), [obs-video.c:583 `download_frame`](https://github.com/obsproject/obs-studio/blob/31.0.0/libobs/obs-video.c#L583) | The GPU→CPU stall on the map (one frame of latency instead) | **partial** — readback is pipelined: `program_bgra` returns the picture drawn last tick (`engine/lib.rs:2985`, `3109`), and NV12 slots are recycled by generation (`Nv12Pool`, `gpu.rs:2966`). But there is no explicit 2-deep staging ring per view, so a consumer that asks out of cadence still waits. | Removes the last "readback on the critical path" case (transitions, studio preview, vcam catch-up). | M |
| 1.10 | **Frame pacing: sleep to ~1 ms, then spin.** `os_sleepto_ns` sleeps `ms-1` then busy-waits on `QueryPerformanceCounter`; libobs calls `timeBeginPeriod(1)` process-wide. | [platform-windows.c:401 `os_sleepto_ns`](https://github.com/obsproject/obs-studio/blob/31.0.0/libobs/util/platform-windows.c#L401), [platform-windows.c:848](https://github.com/obsproject/obs-studio/blob/31.0.0/libobs/util/platform-windows.c#L848) | Frame jitter (at the cost of up to ~1 ms of CPU spin per frame) | **partial** — `thread::sleep(next - now)` with no spin and no `timeBeginPeriod` (`engine/lib.rs:2714`). Windows sleep granularity is ~1 ms by default, and Rust does not raise the timer resolution ‡. | Ferrous's clock costs no spin CPU but can be up to ~1 ms late per frame ‡. Fine at 60 fps (16.7 ms), visible at 144 fps+ or in capture-sync tests. | L |

**Notes on §1**

- 1.1 is the topology OBS is famous for and Ferrous only half has. The missing half is not "compose
  once" (Ferrous does that); it is "every consumer can read the composed texture". That is
  [TEXTURE-FIRST-FRAME.md](TEXTURE-FIRST-FRAME.md), and rows 4.5/4.6 below are its encoder half.
- 1.5 is the one row here where OBS's design is *strictly* better than Ferrous's for the same job.
  A wgpu surface can be given a waitable swapchain only by dropping to raw DXGI (wgpu 30.0.2, per
  `Cargo.lock`, does not expose the swapchain object — **unverified** beyond the public API: there may
  be a `wgpu-hal` path), so this is a "custom surface" project, not a flag. It is still cheap next to
  the frame-representation work.
- 1.6 does not stop OBS's composite; do not copy the idea that "preview off = no GPU". Ferrous's
  `main_idle` does stop it, which is better (see §8.1).

---

## 2. Scene

OBS: a scene is a source with a render callback. `scene_video_render` locks, updates transforms only
when something changed, pushes a clean blend state, and draws visible items bottom-to-top
([obs-scene.c:1055](https://github.com/obsproject/obs-studio/blob/31.0.0/libobs/obs-scene.c#L1055)).

| # | Mechanism | OBS source | What it saves | Ferrous | Expected impact | Risk |
|---|---|---|---|---|---|---|
| 2.1 | **Direct draw by default.** Rendering an item is one `gs_draw_sprite`: the sampler does the scaling, blending is fixed-function. No offscreen unless proven necessary. | [obs-scene.c:893 `render_item`](https://github.com/obsproject/obs-studio/blob/31.0.0/libobs/obs-scene.c#L893) | An offscreen pass *and* its texture per item | **done, and stronger** — every layer is a draw call into the one canvas pass; crop and the scale-filter kernel are in the layer shader (`gpu.rs:23` shader header, `gpu.rs:2247` per-layer uniforms), and blend mode selects one of fixed pipelines (`gpu.rs:1313`). | Already banked. | — |
| 2.2 | **`item_texture_enabled` decides the offscreen.** An item gets a render target only for manual crop, bounds crop, a per-item scale filter, non-default blend, sRGB-off, or a nested scene. | [obs-scene.c:732 `item_texture_enabled`](https://github.com/obsproject/obs-studio/blob/31.0.0/libobs/obs-scene.c#L732) | Offscreens for the (common) plain case | **n/a** — Ferrous never allocates an item target for crop, scale filter or blend; those are shader parameters. | Ferrous is ahead here: a cropped or Lanczos item costs taps, not a full-size pass. | — |
| 2.3 | **The item target is persistent**, resized only when the item's size changes, and a per-frame `rendered` flag stops a target being drawn twice in one frame (`gs_texrender_begin` refuses a second begin). | [obs-scene.c:904-924](https://github.com/obsproject/obs-studio/blob/31.0.0/libobs/obs-scene.c#L904), [texture-render.c:93 `gs_texrender_begin_with_color_space`](https://github.com/obsproject/obs-studio/blob/31.0.0/libobs/graphics/texture-render.c#L93), reset per tick at [obs-scene.c:994](https://github.com/obsproject/obs-studio/blob/31.0.0/libobs/obs-scene.c#L994) | Per-frame texture creation and duplicate passes | **partial** — source textures are cached by frame identity and reused (`gpu.rs:5`, `2123`), and filter targets come from a per-frame pool (`gpufx.rs:132-135`). No item targets exist to persist. | Already banked for the cases Ferrous has. | — |
| 2.4 | **Transform recomputation is conditional**: item dirty flag, source size change, or canvas size change. | [obs-scene.c:1004 `update_transforms_and_prune_sources`](https://github.com/obsproject/obs-studio/blob/31.0.0/libobs/obs-scene.c#L1004), [obs-scene.c:1029](https://github.com/obsproject/obs-studio/blob/31.0.0/libobs/obs-scene.c#L1029) | A matrix build per item per frame | **n/a** — Ferrous builds one small uniform struct per layer per frame from `Transform` (`gpu.rs:2247-2290`). Tens of nanoseconds; caching it would add invalidation bugs for no measurable win. | — | — |
| 2.5 | **Hidden items are skipped entirely** unless a hide transition is running. | [obs-scene.c:1075](https://github.com/obsproject/obs-studio/blob/31.0.0/libobs/obs-scene.c#L1075) | Draw calls and source work for invisible items | **done** — `layer_draws` drops layers with zero opacity or empty geometry (`gpu.rs:766`), and the engine only adds visible items to the scene. | Already banked. | — |
| 2.6 | **Nested scenes render into a texture** the parent samples; child scene items are drawn once per frame into that texture, at the child's size. | [obs-scene.c:732](https://github.com/obsproject/obs-studio/blob/31.0.0/libobs/obs-scene.c#L732) (`item_is_scene`), [obs-scene.c:913-953](https://github.com/obsproject/obs-studio/blob/31.0.0/libobs/obs-scene.c#L913) | A CPU compose + full-frame upload per nested scene per frame | **missing** — nested scenes are composed by a private CPU `Compositor` into BGRA and uploaded as a layer texture (`render/lib.rs:877 compose_nested`, `858`); the result is memoised, so a static child costs nothing (`lib.rs:855`). Groups are imported as nested scenes (`import_obs.rs:448`), so this is common, not exotic. | Per frame **in which the child changes**: 1 CPU compose + 8.3 MB [14.7] upload per nested layer, and it forces the parent's frame to have a CPU path. Biggest scene-side win for multi-scene users. | H |
| 2.7 | **Groups are scene items whose source is a private scene**; they get an item texture only when the group item itself needs one (crop/scale filter/blend), so an untransformed group is just its children drawn in place. | [obs-scene.c:1021-1025](https://github.com/obsproject/obs-studio/blob/31.0.0/libobs/obs-scene.c#L1021), [obs-scene.c:732](https://github.com/obsproject/obs-studio/blob/31.0.0/libobs/obs-scene.c#L732) | A group-sized offscreen for the common case | **partial** — a group is imported as a nested scene (`import_obs.rs:448`), so a multi-item group pays 2.6's CPU compose every time it changes. A single-item group can pass through (`plan_nested`, `render/lib.rs:218`). | Same as 2.6 for multi-item groups; the single-item pass-through is already banked. | M |
| 2.8 | **Crop and bounds crop are texture-coordinate adjustments.** OBS still allocates the item target for a crop (so crop is *not* free there — the target is what lets it clamp sampling), but the crop itself is UV math, not a copy. | [obs-scene.c:712 `crop_enabled`](https://github.com/obsproject/obs-studio/blob/31.0.0/libobs/obs-scene.c#L712), [obs-scene.c:934](https://github.com/obsproject/obs-studio/blob/31.0.0/libobs/obs-scene.c#L934) | A per-item copy (the pixels are sampled, never duplicated) | **done, and stronger** — crop is a UV window plus a widened tap footprint in the layer shader (`gpu.rs:799-840`); no target, no extra pass. | Ferrous is ahead: a crop of a 4K source into a small box uploads only the used region for NV12 sources too (`gpu.rs:2125`, region upload). | — |
| 2.9 | **Per-item scale filter chooses an effect:** below half size → `bilinear_lowres_effect`; otherwise bicubic/lanczos/area; the filter runs while blitting the item target. (The separate 16-pixel shortcut belongs to output scaling, §6.1.) | [obs-scene.c:750-786](https://github.com/obsproject/obs-studio/blob/31.0.0/libobs/obs-scene.c#L750) | Halo/aliasing from too few taps; and the RT itself is reused | **done, differently** — the kernel (point/bilinear/4×4 bicubic/Lanczos-3/area) is applied inline while sampling the source (`gpu.rs:99-160`), so there is no item target and no second pass. Cost is taps, not bandwidth. | Ferrous is ahead on bandwidth (no full-size RT), behind on instructions for huge downscales (Lanczos-3 ignores the footprint; "Area" averages it). Both are small at 1080p. | — |
| 2.10 | **Deinterlace is one shader pass** with the current and previous field textures; six techniques (discard, blend, Yadif, and their 2× variants). | [obs-source-deinterlace.c:315 `deinterlace_render`](https://github.com/obsproject/obs-studio/blob/31.0.0/libobs/obs-source-deinterlace.c#L315), previous-frame textures at [L219-227](https://github.com/obsproject/obs-studio/blob/31.0.0/libobs/obs-source-deinterlace.c#L219) | A CPU deinterlace and its copies | **missing** — no deinterlace path anywhere in `crates/`. | Only matters for interlaced capture cards/camcorders; when needed it is a full-frame pass either way. | M (colour/field-order correctness) |
| 2.11 | **Per-item show/hide transitions** render the item into its target through a transition source, so the item target exists only while the transition runs. | [obs-scene.c:937-953](https://github.com/obsproject/obs-studio/blob/31.0.0/libobs/obs-scene.c#L937) | A second full-frame copy for fades | **done (CPU)** — `SceneItem.show_transition`/`hide_transition` exist (`core/scene.rs:581`) and the engine evaluates them (`engine/lib.rs:4713`), but the blend is CPU-side like scene transitions (§9 rank 4). | Parity of behaviour; cost is folded into the transitions item. | — |

**Notes on §2**

- The one big scene gap is 2.6. It is also the one that unblocks the most: a GPU nested scene is a
  texture-valued layer, which is the same primitive the transitions work needs.
- 2.8 deserves a correction to a common reading of OBS: crop *is* in `item_texture_enabled`, so OBS
  does allocate an item target for a cropped item. It then uses the target to clamp sampling and to
  apply the item's blend/sRGB mode. Ferrous gets the same result with UV math, so "crop costs one
  pass" is an OBS cost Ferrous does not pay.
- 2.10 is a *feature* gap, not a perf gap. It is listed because a deinterlace pass is also the
  cleanest place to demonstrate the "one pass, two textures" pattern Ferrous will need for GPU
  transitions.

---

## 3. Sources

OBS: a source is a state machine with a draw callback. Async (CPU-frame) sources upload on the render
tick; GPU-resident sources are `CUSTOM_DRAW` and own their texture. `obs_source_video_render`
dispatches to the filter chain, then the plugin's `video_render`, a deinterlace pass, or the async
blit ([obs-source.c:2804](https://github.com/obsproject/obs-studio/blob/31.0.0/libobs/obs-source.c#L2804)).

| # | Mechanism | OBS source | What it saves | Ferrous | Expected impact | Risk |
|---|---|---|---|---|---|---|
| 3.1 | **An async frame is uploaded once.** `obs_source_video_tick` selects the newest frame and sets `async_update_texture`; the render path uploads only if `!async_rendered` and clears the flag, so a scene drawn twice (e.g. program + projector) does not upload twice. | [obs-source.c:1191-1208](https://github.com/obsproject/obs-studio/blob/31.0.0/libobs/obs-source.c#L1191) (tick), [obs-source.c:2370 `obs_source_update_async_video`](https://github.com/obsproject/obs-studio/blob/31.0.0/libobs/obs-source.c#L2370), call site [L2774](https://github.com/obsproject/obs-studio/blob/31.0.0/libobs/obs-source.c#L2774) | A full-frame upload per extra draw of the same source | **done** — source textures are cached by frame identity, so static and repeated frames upload once (`gpu.rs:5`, `2123`); the test-pattern source also reuses its frame (`capture/basic.rs:51`). | Already banked. | — |
| 3.2 | **The async cache copies every plane into a pooled frame** (`MAX_ASYNC_FRAMES 30`), then the upload copies again — OBS's two CPU copies per webcam frame. | [obs-source.c:3359-3414](https://github.com/obsproject/obs-studio/blob/31.0.0/libobs/obs-source.c#L3359) (`MAX_ASYNC_FRAMES`, `cache_video`, `copy_frame_data`) | Bounded memory and a frame queue that decouples producer timing | **done, and better** — capture either hands over a GPU texture (WGC ring, zero CPU), an NV12 `Arc` (camera/Link, one copy at the producer), or a BGRA `Arc`; there is no second copy into a cache (`frame.rs:175` pool is for buffers, not uploads). | Ferrous already avoids OBS's double copy on every capture source. | — |
| 3.3 | **Static images load their texture once** and keep it until the file changes; "unload when not showing" optionally frees it when hidden. | [image-source.c:59 `image_source_load_texture`](https://github.com/obsproject/obs-studio/blob/31.0.0/plugins/image-source/image-source.c#L59), draw at [L203](https://github.com/obsproject/obs-studio/blob/31.0.0/plugins/image-source/image-source.c#L203), unload option at [L310](https://github.com/obsproject/obs-studio/blob/31.0.0/plugins/image-source/image-source.c#L310) | A decode + upload per frame | **done** — `ImageSource` holds one decoded frame and clones the `Arc` (`capture/basic.rs:22-42`); the compositor uploads it once by identity. | Already banked. Missing only the optional "unload while hidden" VRAM saving for very large images. | L (for the unload option) |
| 3.4 | **Text rasterises glyphs into one 2048×2048 atlas and a vertex buffer**, both rebuilt only when the text/font changes. | [text-freetype2.c:36](https://github.com/obsproject/obs-studio/blob/31.0.0/plugins/text-freetype2/text-freetype2.c#L36) (atlas size), [L405-517](https://github.com/obsproject/obs-studio/blob/31.0.0/plugins/text-freetype2/text-freetype2.c#L405) (`cache_standard_glyphs`, `cache_glyphs`, `set_up_vertex_buffer`) | A glyph rasterisation and texture upload per frame | **done, differently** — text is rasterised to a tightly sized BGRA frame once per text change (`capture/text.rs:56`, `208-216`), then uploaded once by identity. No atlas, but no per-frame cost either. | Already banked. Ferrous re-rasterises the whole string on a change (not glyph-delta), which matters only for rapidly scrolling chat. | L |
| 3.5 | **Disabled or zero-size filters draw nothing**: `obs_source_skip_video_filter` renders the target with no passes. | [obs-source.c:4327 `obs_source_skip_video_filter`](https://github.com/obsproject/obs-studio/blob/31.0.0/libobs/obs-source.c#L4327), call site [L4245](https://github.com/obsproject/obs-studio/blob/31.0.0/libobs/obs-source.c#L4245) | N-1 passes for a disabled chain | **done** — disabled filters are dropped from the plan (`filters.rs:522`), and filters that provably cannot change a pixel (neutral colour correction, zero-opacity LUT, stationary scroll) are dropped too (`filters.rs:344-388`, `gpufx.rs:132`). | Ferrous is ahead: OBS only skips *disabled* filters, not neutral ones. | — |
| 3.6 | **Last-filter bypass**: if the filter is the last in the chain, the parent is a plain source, and colour spaces match, the filter renders the parent *through* its effect — no target, no extra draw. | [obs-source.c:4189 `can_bypass`](https://github.com/obsproject/obs-studio/blob/31.0.0/libobs/obs-source.c#L4189), [obs-source.c:4239](https://github.com/obsproject/obs-studio/blob/31.0.0/libobs/obs-source.c#L4239), end at [L4307](https://github.com/obsproject/obs-studio/blob/31.0.0/libobs/obs-source.c#L4307) | 1 draw + 1 full-layer target per filtered source | **missing** — the filter chain runs N passes into pooled targets, then the composite samples the last one (`gpu.rs:2189-2237`), so a filtered layer costs N+1 draws where N would do. | One layer-sized target + one draw per filtered source per frame; at 1080p, ~2 MB write + 2 MB read of bandwidth (est.). Small unless many filters. | L–M (shader/colour parity) |
| 3.7 | **Filter targets are reused, never reallocated**: one `filter_texrender` per filter, destroyed only on format change. | [obs-source.c:4249-4256](https://github.com/obsproject/obs-studio/blob/31.0.0/libobs/obs-source.c#L4249) | Per-frame texture creation | **done** — `Fx` keeps a free list and hands targets out per frame (`gpufx.rs:132-135`), with bind-group caching (`gpufx.rs:144-147`). | Already banked. | — |
| 3.8 | **A colour-space conversion pass only when the source's space differs** from the target's; otherwise the source draws straight in. | [obs-source.c:2583 `source_render`](https://github.com/obsproject/obs-studio/blob/31.0.0/libobs/obs-source.c#L2583), conversion target at [L2643](https://github.com/obsproject/obs-studio/blob/31.0.0/libobs/obs-source.c#L2643) | A convert pass for every SDR source in an SDR canvas | **n/a** — the Ferrous canvas is BGRA8/sRGB throughout; HDR capture is tone-mapped to BGRA at the capture edge (`capture/hdr.rs:214`). There is no second canvas colour space to convert between. | — | — |
| 3.9 | **HDR is opt-in**: RGBA16F canvas, tone map on the way out, P010 encode. Off by default. | [obs-video.c:342 `render_convert_texture`](https://github.com/obsproject/obs-studio/blob/31.0.0/libobs/obs-video.c#L342) (`sdr_white_nits`, `hdr_lw`), [obs.c:145 `obs_init_gpu_conversion`](https://github.com/obsproject/obs-studio/blob/31.0.0/libobs/obs.c#L145) | (When off) 2× render-target bandwidth | **partial** — HDR *capture* is handled (scRGB → SDR tone map, `capture/hdr.rs`), but there is no HDR canvas or HDR encode. | Enabling HDR would roughly double canvas bandwidth †; keeping it out is the right budget decision for now. | M (if ever added) |
| 3.10 | **YUV async sources are converted on the GPU into an RGBA texrender once**, then the draw samples that. | [obs-source.c:2208 `update_async_texrender`](https://github.com/obsproject/obs-studio/blob/31.0.0/libobs/obs-source.c#L2208) | A CPU YUV→RGB conversion per frame | **done, and better** — NV12 planes are uploaded as two textures and converted inside the composite shader (`gpu.rs:1780-1880`); no intermediate RGBA texture, and only the visible region is uploaded when the layer shows part of the picture (`gpu.rs:2125`). | Ferrous is ahead: OBS pays a full-size RGBA target per YUV source; Ferrous pays taps in the existing compose pass. | — |

**Notes on §3**

- The source-side gap that matters is 3.6, and it is small. Everything else in OBS's source design is
  either already matched or beaten by Ferrous's identity-keyed texture cache and in-shader conversion.
- 3.2 is worth stating plainly because it is often quoted as an OBS win: for async sources OBS pays
  **two** CPU copies; its fast path is the `CUSTOM_DRAW` capture sources that skip the async API
  entirely. Ferrous's captures are already in the second category.

---

## 4. Textures and copies

OBS's per-mix texture set is fixed at video reset: `render_texture`, `output_texture`,
`convert_textures[3]`, `convert_textures_encode[3]`, two `copy_surfaces[2][3]`, ten pooled
`gpu_encoder_*` textures, plus per-source and per-item targets
([obs-internal.h:266 `obs_core_video_mix`](https://github.com/obsproject/obs-studio/blob/31.0.0/libobs/obs-internal.h#L266),
allocated in [obs.c:658 `obs_create_video_mix`](https://github.com/obsproject/obs-studio/blob/31.0.0/libobs/obs.c#L658)).
Steady state allocates nothing.

| # | Mechanism | OBS source | What it saves | Ferrous | Expected impact | Risk |
|---|---|---|---|---|---|---|
| 4.1 | **One canvas texture** (`render_texture`): cleared once, everything draws into it, nothing is copied out of it for GPU consumers. | [obs.c:425](https://github.com/obsproject/obs-studio/blob/31.0.0/libobs/obs.c#L425), [obs-video.c:170 `render_main_texture`](https://github.com/obsproject/obs-studio/blob/31.0.0/libobs/obs-video.c#L170) | A copy per consumer | **done** — one canvas texture per compositor; the preview pass (`gpu.rs:3258`) and NV12 conversions read it directly. | Already banked. | — |
| 4.2 | **`output_texture` exists separately** so a scaled output never clobbers the canvas. | [obs.c:430](https://github.com/obsproject/obs-studio/blob/31.0.0/libobs/obs.c#L430) | A re-render when a second consumer wants canvas size | **done, differently** — there is no output texture; conversions write into per-geometry NV12 slots from the canvas (`Nv12Pool`, `gpu.rs:2966`). | Already banked; memory is lower (one texture per geometry instead of canvas + output). | — |
| 4.3 | **Two conversion sets**: `convert_textures` for the CPU/staging path and `convert_textures_encode` for the GPU path, so a raw encoder's staging cannot clobber a texture encoder's input. | [obs.c:173-191](https://github.com/obsproject/obs-studio/blob/31.0.0/libobs/obs.c#L173), [obs-video.c:548-560](https://github.com/obsproject/obs-studio/blob/31.0.0/libobs/obs-video.c#L548) | A copy or an ordering hazard between raw and texture encoders | **partial** — one NV12 slot per geometry is shared by every consumer that takes NV12 (FFmpeg, Link, JPEG), while the virtual camera still takes BGRA and in-process encoders copy BGRA. There is no raw-encoder path to collide with. | Ferrous avoids the collision by not sharing, which is exactly the cost 4.5/4.6 remove. | — |
| 4.4 | **Ten pooled shared NV12/P010 textures** (`NUM_ENCODE_TEXTURES`); the compositor pops one, converts into it, and the encode thread recycles it when every encoder is done. | [obs-internal.h:52](https://github.com/obsproject/obs-studio/blob/31.0.0/libobs/obs-internal.h#L52), [obs-video-gpu-encode.c:227 `init_gpu_encoding`](https://github.com/obsproject/obs-studio/blob/31.0.0/libobs/obs-video-gpu-encode.c#L227) | Allocating/freeing an encode surface per frame; lets the compositor run ahead of the encoder | **partial** — Ferrous has a per-encoder slot ring (4 by default, `nvenc/lib.rs:276-310`, measured in [ENCODER-SHARING.md](ENCODER-SHARING.md)), but each slot is a *BGRA* copy of the canvas, and slots are not shared between encoders. | Same protection against blocking; 8–14 MB/frame/encoder more bandwidth than OBS (4.5). | — |
| 4.5 | **`queue_frame` swaps pointers instead of copying.** When a GPU encoder is the only consumer, the converted textures are exchanged with a pool texture (`convert_textures_encode ↔ tf.tex`); `gs_copy_texture` is used only for the raw path or a duplicate. | [obs-video.c:440 `queue_frame`](https://github.com/obsproject/obs-studio/blob/31.0.0/libobs/obs-video.c#L440), swap at [L483-491](https://github.com/obsproject/obs-studio/blob/31.0.0/libobs/obs-video.c#L483) | A full-frame copy per frame on the GPU path | **missing** — the in-process encoder copies the canvas GPU→GPU into its next free BGRA slot, then runs a video-processor blit to NV12 (`nvenc/encoder.rs:185-260`). | 8.3 MB [14.7] copy + an 11.4 MB [20.2] VP blit per encoder per frame; at 60 fps and three encoders ≈ 2.6–4.3 GB/s of VRAM traffic (est.). This is the single largest remaining GPU-bandwidth gap. | M (colour must stay bit-exact) |
| 4.6 | **A keyed mutex hands one texture to several encoders in turn.** `lock_key`/`next_key` are passed with the shared handle; each encoder acquires, copies into its own registered surface, and releases with the next key. | [obs-video.c:440-503](https://github.com/obsproject/obs-studio/blob/31.0.0/libobs/obs-video.c#L483), [obs-video-gpu-encode.c:140-164](https://github.com/obsproject/obs-studio/blob/31.0.0/libobs/obs-video-gpu-encode.c#L140), consumer at [nvenc-d3d11.c:243-247](https://github.com/obsproject/obs-studio/blob/31.0.0/plugins/obs-nvenc/nvenc-d3d11.c#L243) | Copying the frame *between* encoders; CPU sync | **missing** — Ferrous gives each encoder its own slot and orders with shared D3D12↔D3D11 fences (`nvenc/encoder.rs:171-220`), which is correct but costs one copy per encoder rather than one copy total. | With 3 encoders, adopting a shared NV12 texture + keyed mutex saves 2 of 3 copies (~5.2 MB/frame each at 1080p). | M–H (multi-device sync, driver quirks) |
| 4.7 | **A behind encoder duplicates rather than blocks.** When no pool texture is free, `queue_frame` bumps `count` on the queued frame; the encode thread re-encodes the last picture with the next PTS instead of the compositor waiting. | [obs-video.c:442-460](https://github.com/obsproject/obs-studio/blob/31.0.0/libobs/obs-video.c#L442), [obs-video-gpu-encode.c:199-205](https://github.com/obsproject/obs-studio/blob/31.0.0/libobs/obs-video-gpu-encode.c#L199) | A pipeline stall on the render thread | **done** — no free slot → count a skip and submit `Job::Repeat { pts }`; the worker repeats the last picture so PTS stays exact (`nvenc/encoder.rs:458-500`, `1245-1255`). | Already banked. | — |
| 4.8 | **Shared-texture capture avoids CPU pixels**: game capture opens the game's shared handle, WGC/DDA copy the composed surface once on the GPU, CEF opens its shared NT handle. | [game-capture.c:1591 `gs_texture_open_shared`](https://github.com/obsproject/obs-studio/blob/31.0.0/plugins/win-capture/game-capture.c#L1591), [winrt-capture.cpp:171 `CopyResource`](https://github.com/obsproject/obs-studio/blob/31.0.0/libobs-winrt/winrt-capture.cpp#L171), [d3d11-duplicator.cpp:285](https://github.com/obsproject/obs-studio/blob/31.0.0/libobs-d3d11/d3d11-duplicator.cpp#L285), [browser-client.cpp:385](https://github.com/obsproject/obs-browser/blob/a76b4d8810a0a33e91ac5b76a0b1af2f22bf8efd/browser-client.cpp#L385) | A full-frame CPU readback + upload per captured frame | **partial** — WGC is a shared D3D11 ring with no CPU pixels (`capture/wgc.rs`); game capture does not exist; monitor capture uses WGC, not DDA; the browser decodes PNG/WebP per frame (`capture/browser.rs:98`). | Browser sources are the biggest remaining capture cost: a 1080p PNG decode per frame is ~2–6 ms of CPU (est.) plus an upload. | M–H (browser engine work) |
| 4.9 | **Media hardware decode still round-trips through RAM** (`av_hwframe_transfer_data` to a software frame, then the async cache copy, then upload). | [decode.c:307-319](https://github.com/obsproject/obs-studio/blob/31.0.0/shared/media-playback/media-playback/decode.c#L307) | — (this is the cost) | **missing** (parity with OBS) — MF decodes to NV12 in system memory (`capture/mfcam.rs`, `mfmedia.rs`); the GPU compositor uploads it. Same shape as OBS: one decode-side copy, one upload, no GPU-resident frame. | **This is the one place Ferrous can beat OBS's decoder instead of copying it**: FFmpeg's D3D11VA can hand over a GPU texture, and Ferrous already has `src_nv12` as a first-class view. | H (format/colour parity) |
| 4.10 | **Texture views select sRGB vs linear** — `shaderResLinear` and `shaderRes` are two SRVs on the same texture, so gamma is a view choice, not a pass. | [d3d11-subsystem.cpp:1835-1853](https://github.com/obsproject/obs-studio/blob/31.0.0/libobs-d3d11/d3d11-subsystem.cpp#L1835) | An extra pass per source with a mismatched format | **n/a** — the canvas and every layer texture are `*Srgb` formats in wgpu, and sampling does the decode; there is no second view to choose. | — | — |
| 4.11 | **Encoder surfaces are pinned** (`DXGI_RESOURCE_PRIORITY_MAXIMUM`) so the driver does not evict them under VRAM pressure. | [nvenc-d3d11.c:115](https://github.com/obsproject/obs-studio/blob/31.0.0/plugins/obs-nvenc/nvenc-d3d11.c#L115), [nvenc-d3d11.c:201](https://github.com/obsproject/obs-studio/blob/31.0.0/plugins/obs-nvenc/nvenc-d3d11.c#L201) | A re-upload after eviction (a hitch, not a steady cost) | **missing** — Ferrous's NV12 textures are created with default eviction priority (`nvenc/encoder.rs:270-290`). | Removes a class of one-off hitches on full VRAM (4K + HDR + many sources). | L |
| 4.12 | **Asynchronous frame pools are bounded** so a stalled consumer cannot grow memory without limit. | [obs-source.c:3359 `MAX_ASYNC_FRAMES 30`](https://github.com/obsproject/obs-studio/blob/31.0.0/libobs/obs-source.c#L3359), [obs-source.c:3367](https://github.com/obsproject/obs-studio/blob/31.0.0/libobs/obs-source.c#L3367) | Unbounded memory | **done** — `FramePool` caps at 6 frames/64 MB (`frame.rs:175`), the NV12 pool ages out (`gpu.rs:2121`), and the async cache equivalent is bounded by channel sizes. | Already banked. | — |

**Notes on §4**

- 4.5 + 4.6 are the same purchase: a shared NV12 texture per geometry, written once per tick, read by
  every encoder. Ferrous already has the pool, the fences and the geometry keying; what is missing is
  letting two consumers read one slot instead of each owning a copy.
- Do **not** copy 4.6's implementation choice blindly: a keyed mutex is the D3D11 way to serialise
  several *devices* reading one resource. Ferrous's encoders each have their own D3D11 device, so the
  mutex is applicable, but the same effect can be had by giving each encoder a fence-ordered read of a
  shared slot — fewer cross-device locks. Measure both if this is picked up.
- 4.9 is a "beat, do not copy": OBS reads the decoded frame back because its decoder API is
  frame-in-RAM. Ferrous's `src_nv12` exists precisely so that does not have to be true.

---

## 5. Encoders

OBS: an encoder is either raw (gets `video_data` from the video-io thread) or texture-based (gets
`encoder_texture` from the GPU encode thread). `obs_encoder_set_video` attaches both to the same
`video_t`; capability flags decide the path
([obs-encoder.c:185 `gpu_encode_available`](https://github.com/obsproject/obs-studio/blob/31.0.0/libobs/obs-encoder.c#L185)).

| # | Mechanism | OBS source | What it saves | Ferrous | Expected impact | Risk |
|---|---|---|---|---|---|---|
| 5.1 | **Texture encoders attach to the mix** (`OBS_ENCODER_CAP_PASS_TEXTURE`), so the frame never leaves the GPU and no extra scene render happens. | [obs-encoder.c:185](https://github.com/obsproject/obs-studio/blob/31.0.0/libobs/obs-encoder.c#L185), [obs-video-gpu-encode.c:151-164](https://github.com/obsproject/obs-studio/blob/31.0.0/libobs/obs-video-gpu-encode.c#L151) | Readback + upload per output | **done** — in-process NVENC consumes the canvas GPU-side (`nvenc/encoder.rs`), and outputs pick it when allowed (`zero_copy_encoding`). | Already banked; this is Ferrous's strongest part of the stream path. | — |
| 5.2 | **One conversion for all consumers**: the mix converts once into `convert_textures_encode`, and every texture encoder reads that same pair. | [obs-video.c:342 `render_convert_texture`](https://github.com/obsproject/obs-studio/blob/31.0.0/libobs/obs-video.c#L342) | N-1 conversions for N outputs at the same size | **partial** — one NV12 conversion per geometry is shared by FFmpeg/Link/JPEG consumers (`gpu.rs:364 convert_nv12_for`), but in-process encoders take BGRA and each runs its own VP blit. | See 4.5: 8.3 MB [14.7] copy + VP blit per encoder per frame. | M |
| 5.3 | **A per-encoder mix handles a different output size**, created once and shared by every encoder with the same size/format/space (`maybe_set_up_gpu_rescale`). | [obs-encoder.c:200](https://github.com/obsproject/obs-studio/blob/31.0.0/libobs/obs-encoder.c#L200), mix at [L258](https://github.com/obsproject/obs-studio/blob/31.0.0/libobs/obs-encoder.c#L258) | Re-scaling the scene per output; a scale pass shared by outputs of the same size | **done, differently** — the NV12 pool is keyed by `(width, height, jfif)` and converts straight from the canvas (`Nv12Key`, `gpu.rs:2980`); two outputs at the same size share one slot. In-process encoders scale in their own VP blit. | Already banked for byte consumers; 5.2 would extend it to texture encoders. | — |
| 5.4 | **Mid-range NVENC defaults**: P5 preset, HQ tuning, quarter-resolution multipass, 2 B-frames, look-ahead off unless asked, spatial AQ strength 8. | [nvenc.c:165 `get_nv_preset`](https://github.com/obsproject/obs-studio/blob/31.0.0/plugins/obs-nvenc/nvenc.c#L165), [nvenc.c:288-333](https://github.com/obsproject/obs-studio/blob/31.0.0/plugins/obs-nvenc/nvenc.c#L288) (look-ahead/AQ), [nvenc.c:365](https://github.com/obsproject/obs-studio/blob/31.0.0/plugins/obs-nvenc/nvenc.c#L365) (multipass) | The expensive end of the preset/analysis ladder by default | **partial** — Ferrous defaults to preset 5 / HQ / AQ 8, but **no B-frames and no multipass** by default ([STREAM-PATH.md](STREAM-PATH.md) §9 lists the recommended default as `qres` + 2 B-frames against the live default of multipass-off/0 B-frames). | `qres` measured **+7%** throughput and slightly better VMAF at 1080p; 2 B-frames is the compression default on real content. Adopting them is free quality/throughput. | L |
| 5.5 | **QSV defaults**: "normal" latency = async depth 4 + a 60-frame look-ahead for CBR/VBR; "low" = 30. | [obs-qsv11.c:608-621](https://github.com/obsproject/obs-studio/blob/31.0.0/plugins/obs-qsv11/obs-qsv11.c#L608) | (This is the cost, not a saving) | **n/a** — no in-process QSV path; FFmpeg's `h264_qsv` defaults are FFmpeg's, not OBS's. | If QSV-in-FFmpeg is ever tuned, the 60-frame default is the thing to override. | — |
| 5.6 | **AMF downshifts the preset automatically** when the encoder cannot sustain the requested throughput. | [texture-amf.cpp:406 `refresh_throughput_caps`](https://github.com/obsproject/obs-studio/blob/31.0.0/plugins/obs-ffmpeg/texture-amf.cpp#L406), [L419 `check_preset_compatibility`](https://github.com/obsproject/obs-studio/blob/31.0.0/plugins/obs-ffmpeg/texture-amf.cpp#L419) | Frame drops on a weak encoder | **missing** — no AMF path, and no equivalent "step down when behind" policy for NVENC (the worker repeats frames instead, 4.7). | Only relevant to AMD machines; on NVIDIA the ASIC is never the constraint at 60 fps ([STREAM-PATH.md](STREAM-PATH.md) §7). | L |
| 5.7 | **Split-frame encoding** across several NVENC engines, chosen from the GPU's engine count. | [nvenc.c:302-311](https://github.com/obsproject/obs-studio/blob/31.0.0/plugins/obs-nvenc/nvenc.c#L302) (buffer sizing), [nvenc.c:365](https://github.com/obsproject/obs-studio/blob/31.0.0/plugins/obs-nvenc/nvenc.c#L365) | Nothing; it spends engines to cut latency/raise throughput | **done** — `SplitEncode::{Auto,Force,Off}` with the negotiated `SplitMode` (`nvenc/lib.rs:223-244`). | Already banked. | — |
| 5.8 | **Look-ahead, AQ and multipass are the expensive knobs, and OBS keeps them bounded**: look-ahead depth 8 when enabled, buffer count `max(4, interval·2·2)` capped at 64, `qres` by default. | [nvenc.c:288-323](https://github.com/obsproject/obs-studio/blob/31.0.0/plugins/obs-nvenc/nvenc.c#L288), [nvenc.c:302](https://github.com/obsproject/obs-studio/blob/31.0.0/plugins/obs-nvenc/nvenc.c#L302) | Look-ahead latency and CUDA work | **done** — measured and bounded: look-ahead off for streaming, `qres` recommended, surface count matches FFmpeg/OBS (`surface_count`, [STREAM-PATH.md](STREAM-PATH.md) §5.1, §11). | Already banked; Ferrous has the measurements OBS lacks. | — |
| 5.9 | **Concurrent sessions are the encoder's hard limit** (8 per system on non-qualified GPUs ‡). OBS opens one session per encoder and surfaces the driver error. | [nvenc.c](https://github.com/obsproject/obs-studio/blob/31.0.0/plugins/obs-nvenc/nvenc.c) (session open + error path); limit documented in the [NVENC application note](https://docs.nvidia.com/video-technologies/video-codec-sdk/13.0/nvenc-application-note/index.html) ‡ | (This is a failure mode, not a saving) | **missing** — [ENCODER-SHARING.md](ENCODER-SHARING.md) lists the live-session counter as "still needed". Sessions are opened per encoder/sink without a budget. | Stream + record + replay + 2 Link viewers can reach the limit; the failure today is an opaque NVENC error rather than a budget decision. | L–M |
| 5.10 | **Encoder groups** start several encoders on the same frame so A/V and multi-output timestamps line up. | [obs-video.c:797 `add_ready_encoder_group`](https://github.com/obsproject/obs-studio/blob/31.0.0/libobs/obs-video.c#L797), [obs-video-gpu-encode.c:91-99](https://github.com/obsproject/obs-studio/blob/31.0.0/libobs/obs-video-gpu-encode.c#L91) | Drift between outputs | **partial** — the encoder hub shares one session and one PTS *space* across sinks ([ENCODER-SHARING.md](ENCODER-SHARING.md)); the absolute-PTS/DTS contract (the worker still subtracts `first_pts`) is on that document's "still needed" list. | Simultaneous start is banked; a non-zero start timestamp is the remaining drift risk. | L |
| 5.11 | **Encoder workers run at raised priority.** Ferrous does this; OBS relies on the OS scheduler plus the separate encode thread. | [obs-video-gpu-encode.c:22 `gpu_encode_thread`](https://github.com/obsproject/obs-studio/blob/31.0.0/libobs/obs-video-gpu-encode.c#L22) | Late encodes under CPU contention | **done** — `THREAD_PRIORITY_HIGHEST` on the `gpu-encoder` worker (`EncoderOptions::priority`, [ENCODER-SHARING.md](ENCODER-SHARING.md) §4.3). | Already banked. | — |
| 5.12 | **The surface/bitstream pool is sized from look-ahead + B-frames** (`max(4, frameIntervalP·2·2)`, plus look-ahead, capped 64) so the SDK never runs out mid-flight. | [nvenc.c:302-311](https://github.com/obsproject/obs-studio/blob/31.0.0/plugins/obs-nvenc/nvenc.c#L302) | A session restart after an `INVALID_PARAM`; a stall on a too-small pool | **done** — `surface_count(lookahead, bframes)` mirrors it, and P7+fullres now has a hardware regression test ([STREAM-PATH.md](STREAM-PATH.md) §11). | Already banked. | — |

**Notes on §5**

- Ferrous's encoder layer is ahead of OBS on measurement and session sharing, and behind on exactly one
  structural thing: the frame handed to the encoder is a per-encoder BGRA copy rather than a shared
  NV12 picture (5.2 / 4.5). Everything else is parity or better.
- 5.4 is a five-line change with a measured justification. It should not wait for the structural work.

---

## 6. Scaling and colour

OBS's output conversion is a shader pass per plane; the scaling kernel is chosen from the user's
`scale_type` with two automatic shortcuts, and the canvas can be SDR (BGRA) or HDR (RGBA16F) with
tone mapping on the way out.

| # | Mechanism | OBS source | What it saves | Ferrous | Expected impact | Risk |
|---|---|---|---|---|---|---|
| 6.1 | **Within 16 px of the target, use the cheap default effect.** `resolution_close` compares each axis with a 16-pixel tolerance and returns the plain bilinear/default effect even if the user chose Lanczos. | [obs-video.c:243 `resolution_close`](https://github.com/obsproject/obs-studio/blob/31.0.0/libobs/obs-video.c#L243), [obs-video.c:251 `get_scale_effect`](https://github.com/obsproject/obs-studio/blob/31.0.0/libobs/obs-video.c#L251) | The expensive kernel when it cannot visibly differ | **missing** — when the NV12 conversion scales, it always runs the triangle/tap path, and item scale filters always run the chosen kernel, regardless of how close the sizes are. | Taps and bandwidth for a near-1:1 scale where the kernel is invisible. Small per frame; it is free to add. | L |
| 6.2 | **Below half size, use the low-resolution bilinear effect** because higher-order kernels cannot sample enough pixels. | [obs-video.c:217-240 `get_scale_effect_internal`](https://github.com/obsproject/obs-studio/blob/31.0.0/libobs/obs-video.c#L217), item path at [obs-scene.c:762](https://github.com/obsproject/obs-studio/blob/31.0.0/libobs/obs-scene.c#L762) | Halo/aliasing and wasted taps on large downscales | **done, and better** — the scaled NV12 pass uses a separable triangle filter whose footprint widens as it shrinks (`gpu.rs:3803-3813`), which averages the whole footprint instead of point-sampling. | Already banked; this is why Ferrous's 1440p→1080p NV12 matches the CPU converter at 54.8 dB ([STREAM-PATH.md](STREAM-PATH.md) §10). | — |
| 6.3 | **Scale-type selection is per-canvas** (bicubic default; Lanczos and area are selectable), applied to the one canvas→output pass. | [window-basic-main.cpp:4385 `GetScaleType`](https://github.com/obsproject/obs-studio/blob/31.0.0/UI/window-basic-main.cpp#L4385) | — | **partial** — output scaling uses the triangle filter (1:1-compatible with the CPU path), not a user-selectable bicubic/Lanczos/area. Item-level filters do expose the full set (`core/scene.rs:210`). | Encode-side scaling is the one place a sharper kernel could matter; the triangle filter was chosen for bit-exactness with the CPU converter. Do not change it without a quality test. | M (if changed) |
| 6.4 | **NV12/I420/P010 are converted with one pass per plane** (2 for NV12/P010, 3 for I420/I010), with the colour matrix chosen from the format. | [obs-video.c:322 `render_convert_plane`](https://github.com/obsproject/obs-studio/blob/31.0.0/libobs/obs-video.c#L322), [obs-video.c:342](https://github.com/obsproject/obs-studio/blob/31.0.0/libobs/obs-video.c#L342), matrices at [obs.c:46 `calc_gpu_conversion_sizes`](https://github.com/obsproject/obs-studio/blob/31.0.0/libobs/obs.c#L46) | A CPU colour conversion and its copies | **partial** — NV12 is done (Y and UV passes at BT.709 limited, `gpu.rs:3803`, with a scaled variant); there is no P010/I420/I444 output path. | Adding P010 would double plane bytes and is only needed for HDR/10-bit output, which Ferrous does not have. | M |
| 6.5 | **Framebuffer sRGB is toggled per draw** so a linear texture sampled into an sRGB target is encoded once at write time. | [d3d11-subsystem.cpp:2051 `device_enable_framebuffer_srgb`](https://github.com/obsproject/obs-studio/blob/31.0.0/libobs-d3d11/d3d11-subsystem.cpp#L2051), use at [obs-video.c:289](https://github.com/obsproject/obs-studio/blob/31.0.0/libobs/obs-video.c#L289) | A manual gamma pass | **n/a** — wgpu's `*Srgb` render targets do the encode in fixed function; there is one colour space and no toggle. | — | — |
| 6.6 | **HDR is a separate, more expensive path**: RGBA16F canvas (2× bytes), tone map/multiply on output, P010 encode. | [obs.c:425](https://github.com/obsproject/obs-studio/blob/31.0.0/libobs/obs.c#L425), [obs-video.c:342](https://github.com/obsproject/obs-studio/blob/31.0.0/libobs/obs-video.c#L342) | (Cost when on) | **n/a today** — no HDR canvas; HDR capture is tone-mapped down at the edge (`capture/hdr.rs`), which is the cheap direction. Adding an HDR canvas is rank 19 and needs its own budget. | If HDR output is ever added, expect ~2× render-target bandwidth and a new conversion path; budget it as a separate project ‡. | H |
| 6.7 | **Preview scaling happens at the blit**, not in the scene: `previewScale` changes the viewport size only. | [window-basic-main.cpp:4281](https://github.com/obsproject/obs-studio/blob/31.0.0/UI/window-basic-main.cpp#L4281) | A full-resolution preview copy | **done** — `set_preview_width` + `PreviewPass` render at preview size (`gpu.rs:395`, `3258`). | Already banked. | — |

**Notes on §6**

- 6.1 is a two-line policy change and should be taken; 6.2 shows Ferrous is already past OBS on the
  case that matters most (large downscales).
- The colour matrix in OBS covers BT.601/709/2020 because it accepts many input formats. Ferrous has
  one input model (BGRA/sRGB) plus NV12 sources; its BT.709 assumption is correct for the stream
  targets it supports, and is a *documented limitation*, not an accident.

---

## 7. OS and scheduling

| # | Mechanism | OBS source | What it saves | Ferrous | Expected impact | Risk |
|---|---|---|---|---|---|---|
| 7.1 | **Process GPU scheduling priority**: `D3DKMTSetProcessSchedulingPriorityClass` — realtime when HAGS is off, high when HAGS is on (OBS's own choice; the reason is inferred †). | [d3d11-subsystem.cpp:419 `set_priority`](https://github.com/obsproject/obs-studio/blob/31.0.0/libobs-d3d11/d3d11-subsystem.cpp#L419), [L428-430](https://github.com/obsproject/obs-studio/blob/31.0.0/libobs-d3d11/d3d11-subsystem.cpp#L428) | Render-thread latency while a game saturates the GPU | **partial** — Ferrous calls `D3DKMTSetProcessSchedulingPriorityClass`, trying high then realtime, without checking HAGS (`engine/lib.rs:2572-2588`). | On a HAGS machine the realtime request may be ignored or behave differently ‡; the fallback ordering is otherwise fine. | L |
| 7.2 | **`IDXGIDevice::SetGPUThreadPriority`** raises the priority of the GPU work submitted by the process's threads. | [d3d11-subsystem.cpp:436](https://github.com/obsproject/obs-studio/blob/31.0.0/libobs-d3d11/d3d11-subsystem.cpp#L436) | Queue scheduling latency under contention | **missing** — no equivalent call on the D3D12 device. | Small, and only visible when another process saturates the 3D queue. | L |
| 7.3 | **HAGS is detected** (via `D3DKMT_WDDM_2_7_CAPS`) and the priority policy adapts. | [d3d11-subsystem.cpp:447 `HagsStatus`](https://github.com/obsproject/obs-studio/blob/31.0.0/libobs-d3d11/d3d11-subsystem.cpp#L447), used at [L636](https://github.com/obsproject/obs-studio/blob/31.0.0/libobs-d3d11/d3d11-subsystem.cpp#L636) | Choosing a policy that the OS actually honours | **missing** | Same as 7.1; a log line and a branch, no runtime cost. | L |
| 7.4 | **Flip-model swapchain with a waitable object**: `DXGI_SWAP_EFFECT_FLIP_DISCARD` + `DXGI_SWAP_CHAIN_FLAG_FRAME_LATENCY_WAITABLE_OBJECT`, then present gating on that handle. | [d3d11-subsystem.cpp:221-252](https://github.com/obsproject/obs-studio/blob/31.0.0/libobs-d3d11/d3d11-subsystem.cpp#L221), [L2305-2311](https://github.com/obsproject/obs-studio/blob/31.0.0/libobs-d3d11/d3d11-subsystem.cpp#L2305) | A blocking present; a queue of stale frames | **missing** — the preview is an egui/wgpu window surface with no waitable-object access. | One blocked present stalls the whole frame clock (§1.5). The fix is a raw DXGI swapchain for the preview window, or a wgpu feature if one appears. | M |
| 7.5 | **Maximum frame latency is raised** (`SetMaximumFrameLatency(16)`) to prevent present stalls at the cost of latency. | [d3d11-subsystem.cpp:409](https://github.com/obsproject/obs-studio/blob/31.0.0/libobs-d3d11/d3d11-subsystem.cpp#L409) | Present stalls caused by DWM back-pressure | **n/a** — wgpu manages frame latency for its surface; there is no device-level equivalent to call (the exact policy wgpu installs is **unverified**). | — | — |
| 7.6 | **Frame pacing** sleep+spin with `timeBeginPeriod(1)`. | [platform-windows.c:401](https://github.com/obsproject/obs-studio/blob/31.0.0/libobs/util/platform-windows.c#L401), [L848](https://github.com/obsproject/obs-studio/blob/31.0.0/libobs/util/platform-windows.c#L848) | Jitter | **partial** — plain `thread::sleep` (§1.10). | Up to ~1 ms of added lateness per frame ‡; no spin CPU. | L |
| 7.7 | **Windows graphics preference decides the adapter**; OBS renders on one adapter and treats cross-adapter capture as a copy/fallback. | [OBS GPU selection guide](https://obsproject.com/kb/gpu-selection-guide) ‡ | A cross-GPU copy per frame | **n/a** — Ferrous binds to one adapter and falls back to a CPU frame when a capture's LUID differs (`engine/lib.rs:4587 accepts_gpu_frame`, `gpu.rs:adapter_luid`). | — | — |
| 7.8 | **Capture cadence is capped**: game capture defaults to 2× the OBS frame interval (and can be limited to 1×), desktop duplication acquires once per tick, WGC follows the compositor. | [d3d11-duplicator.cpp:260 `AcquireNextFrame`](https://github.com/obsproject/obs-studio/blob/31.0.0/libobs-d3d11/d3d11-duplicator.cpp#L260), game-capture tick at [game-capture.c:1804](https://github.com/obsproject/obs-studio/blob/31.0.0/plugins/win-capture/game-capture.c#L1804) | Producing more frames than the compositor consumes | **partial** — the WGC source is started with the canvas rate and a `max_fps` (`capture/wgc.rs:418-431`), and the ring drops frames when the consumer is behind; no minimum update interval is requested from WGC. | At a 30 fps canvas the capture path still copies at the display rate when the game repaints faster ‡. | L |
| 7.9 | **Keep-awake while output is live** (`SetThreadExecutionState` / display sleep inhibit). | [platform-windows.c:1223 `os_inhibit_sleep_create`](https://github.com/obsproject/obs-studio/blob/31.0.0/libobs/util/platform-windows.c#L1223) | A sleeping display/PC mid-stream | **done** — `KeepAwake` sets `ES_CONTINUOUS \| ES_SYSTEM_REQUIRED \| ES_DISPLAY_REQUIRED` while live (`engine/lib.rs:2545-2558`). | Already banked. | — |
| 7.10 | **DWM composition**: the flip model lets DWM scan out the back buffer directly instead of blitting it into a redirection surface; there is no app-level lever beyond the swapchain flip (7.4). | [d3d11-subsystem.cpp:227-235](https://github.com/obsproject/obs-studio/blob/31.0.0/libobs-d3d11/d3d11-subsystem.cpp#L227) | A compositor copy per present (in the legacy blt model) | **n/a** — the app does not own its swapchain today; when 7.4 is done the flip model comes with it. | Covered by 7.4. | — |
| 7.11 | **Overlays** (RTSS, Discord, NVIDIA) inject into a game's present; OBS sees them in the shared-texture and duplication paths, and only some of them in WGC window capture. | [game-capture.c:1591](https://github.com/obsproject/obs-studio/blob/31.0.0/plugins/win-capture/game-capture.c#L1591) (shared texture includes what the game presented) ‡ | No saving; a correctness caveat | **n/a** — Ferrous captures with WGC, so an overlay drawn by a separate top-level window may be absent from the capture. No performance lever exists. | None. Documented so "missing overlay" is not mistaken for a bug in the capture ring. | — |

**Notes on §7**

- The OS rows are cheap and independent of the frame-representation work. 7.1–7.3 are an afternoon;
  7.4 is the only one with a real design cost.
- Do not chase 7.5. It is an OBS workaround for its own present model; wgpu's surface configuration
  already expresses the intent.

---

## 8. What OBS gets wrong (do not copy)

These are mechanisms OBS uses that cost it GPU/CPU time. They are listed because "OBS is cheap" is
often used to justify copying them; Ferrous is better on several and must not regress.

This table uses **better / parity / partial** in the "Ferrous today" column instead of the §0.1 legend:
the question here is whether Ferrous has already avoided the cost, not whether it has adopted a
mechanism.

| # | OBS cost | OBS source | What it costs | Ferrous today | What to do instead |
|---|---|---|---|---|---|
| 8.1 | **It never idles.** The main mix renders every graphics tick, with preview off, no stream and no recording. Preview-off removes the blit, not the composite. | [obs-video.c:916 `output_frames`](https://github.com/obsproject/obs-studio/blob/31.0.0/libobs/obs-video.c#L916), [obs-video.c:1097](https://github.com/obsproject/obs-studio/blob/31.0.0/libobs/obs-video.c#L1097) | A full scene evaluation at the canvas rate forever | **better** — the memo plus `main_idle` skip composition when nothing changed and nothing consumes the frame (`engine/lib.rs:3154`). | Keep it. Any texture-first change must preserve the "nothing changed → no compose" test (`last_was_memoized`). |
| 8.2 | **Multiview live-renders every scene cell** and marks every scene "showing", which keeps hidden scenes' captures, decoders and browsers alive. | [multiview.cpp:209 `Multiview::Render`](https://github.com/obsproject/obs-studio/blob/31.0.0/UI/multiview.cpp#L209), source render at [L417](https://github.com/obsproject/obs-studio/blob/31.0.0/UI/multiview.cpp#L417), `obs_source_inc_showing` at [L171](https://github.com/obsproject/obs-studio/blob/31.0.0/UI/multiview.cpp#L171) | N scene renders per multiview frame + every hidden source's producer running | **better** — thumbnails come from one auxiliary preview pass at ~10 fps and hidden projectors/multiview stop engine work ([STREAM-PATH.md](STREAM-PATH.md) §2.14). | Keep the cadence and the "showing" discipline. Do not adopt per-cell scene renders to get per-cell fidelity. |
| 8.3 | **Studio Mode renders two scenes**: a duplicated preview scene (or a private-copy duplicate) is shown live in the preview pane while the program mix renders the real scene. | [window-basic-main-transitions.cpp:1458 `CreateProgramDisplay`](https://github.com/obsproject/obs-studio/blob/31.0.0/UI/window-basic-main-transitions.cpp#L1458), duplicate at [L1464-1474](https://github.com/obsproject/obs-studio/blob/31.0.0/UI/window-basic-main-transitions.cpp#L1464), `inc_showing` at [L1478](https://github.com/obsproject/obs-studio/blob/31.0.0/UI/window-basic-main-transitions.cpp#L1478), live render at [window-basic-main.cpp:4302-4308](https://github.com/obsproject/obs-studio/blob/31.0.0/UI/window-basic-main.cpp#L4302) | A second full scene evaluation + duplicate scene state | **partial** — studio mode composes a separate studio scene for the preview (`engine/lib.rs:1458`, `studio_preview`), but at preview size via the auxiliary pass. | Keep it at preview size and preview cadence. Do not copy OBS's full-resolution program+preview pair. |
| 8.4 | **Projectors re-render their source or scene** every display frame; a scene projector is a full extra scene evaluation. | [window-projector.cpp:201-203](https://github.com/obsproject/obs-studio/blob/31.0.0/UI/window-projector.cpp#L201) | A scene render per projector | **better** — projectors sample a preview-size pass (commit `b0479be`). | Keep viewport-sized rendering; never give a projector its own scene evaluation. |
| 8.5 | **Virtual camera in non-program modes creates another view/mix** and renders it. | [window-basic-main.cpp:1427](https://github.com/obsproject/obs-studio/blob/31.0.0/UI/window-basic-main.cpp#L1427) (vcam output type) ‡ | A second scene render + conversion | **better** — program frames go to the camera worker, read back only near the 30 fps send deadline (`engine/lib.rs:2313 vcam_wants_bgra`), then converted to NV12 on the CPU. | Keep the deadline-only readback; upgrade the frame to NV12 (rank 7) rather than adding a mix. |
| 8.6 | **Media hardware decode reads back to system memory** and re-uploads. | [decode.c:307](https://github.com/obsproject/obs-studio/blob/31.0.0/shared/media-playback/media-playback/decode.c#L307) | 8.3 MB [14.7] down + 3.1 [5.5] up per frame at 1080p (est.) | **parity** — MF decode also lands in RAM (`mfmedia.rs`). | This is the one OBS cost that is *worth beating*: use D3D11VA's texture output and `src_nv12`/shared NV12 so nothing crosses PCIe (rank 10). |
| 8.7 | **Browser sources default to the canvas frame rate** and stay alive when hidden unless "shutdown when not visible" is set. | [obs-browser-source.cpp:212-225](https://github.com/obsproject/obs-browser/blob/a76b4d8810a0a33e91ac5b76a0b1af2f22bf8efd/obs-browser-source.cpp#L212), [L393-419](https://github.com/obsproject/obs-browser/blob/a76b4d8810a0a33e91ac5b76a0b1af2f22bf8efd/obs-browser-source.cpp#L393) | A CEF paint + upload at canvas rate per browser source, even off-screen | **partial** — Ferrous drives a CDP screencast with its own cadence and decodes PNG/WebP (`capture/browser.rs`), so the CPU cost is a decode rather than a CEF paint; it does not stop when hidden. | Set the screencast frame rate to what the layer needs, pause it when the source is not visible, and move to a GPU surface if the engine exposes one (rank 11). |
| 8.8 | **Capture is full resolution**: a 4K monitor is copied at 4K even for a 1080p canvas. | [d3d11-duplicator.cpp:225-243](https://github.com/obsproject/obs-studio/blob/31.0.0/libobs-d3d11/d3d11-duplicator.cpp#L225) | A 4K copy + a 4K texture for a 1080p program | **parity** — WGC captures the monitor's native size. | Cannot ask WGC for a smaller surface, but the copy can be a scaled blit at capture time when the canvas is smaller (saves VRAM and the composite read). Measure before doing it: a scaled capture blit can be cheaper than a full-size texture. |
| 8.9 | **HDR is expensive when on** (RGBA16F canvas, tone map, 10-bit encode) and there is no warning about the bandwidth. | [obs.c:425](https://github.com/obsproject/obs-studio/blob/31.0.0/libobs/obs.c#L425) | ~2× render-target bandwidth ‡ | **n/a** — SDR-only canvas; HDR capture is tone-mapped at the edge. | Keep SDR as the default; if HDR is added, make it a separate budget line with its own measurements. |
| 8.10 | **No warning when an item scale filter or crop adds a full-size offscreen.** | [obs-scene.c:732](https://github.com/obsproject/obs-studio/blob/31.0.0/libobs/obs-scene.c#L732) (the decision exists; the UI does not surface it) | An invisible per-item pass | **n/a for crop** (Ferrous has no item target), relevant for filters (3.6). | Surface a "filter passes per frame" counter in Stats rather than a warning; Ferrous already has gated timings (`engine/lib.rs:2596 timings_wanted`) to hang it on. |
| 8.11 | **Only identical mixes are reused**; a different output size creates a whole new mix and re-renders the scene into it. | [obs-video.c:134](https://github.com/obsproject/obs-studio/blob/31.0.0/libobs/obs-video.c#L134) | A scene evaluation per distinct output size | **better** — one canvas, converted per geometry (`Nv12Pool`). | Keep the geometry-keyed conversion; never add per-output mixes. |
| 8.12 | **The scene has no memo**: every visible item is re-evaluated and re-drawn every tick even if nothing changed. | [obs-scene.c:1055](https://github.com/obsproject/obs-studio/blob/31.0.0/libobs/obs-scene.c#L1055) | The whole scene graph per tick | **better** — memo keyed on the visible layer set (`render/lib.rs:983`). | Preserve memoisation when nested scenes become textures: a nested texture must be invalidated by the same identity rules, or the memo will pin a stale child. |
| 8.13 | **A second output at a different size costs a second scene render** (unless an encoder-only mix of exactly that size already exists). | [obs-encoder.c:200](https://github.com/obsproject/obs-studio/blob/31.0.0/libobs/obs-encoder.c#L200) | A scene evaluation per distinct size | **better** — one canvas, NV12 per geometry. | Keep it. |

**Notes on §8**

- 8.1, 8.2, 8.11, 8.12, 8.13 are already Ferrous wins. The risk in every structural proposal below is
  silently giving them back: a texture-valued frame must keep the memo, the idle skip and the
  geometry-keyed conversion, or the change is a net loss.
- 8.6 and 8.7 are the two places where Ferrous currently has *the same* cost as OBS and could beat it.
  They are ranked in §9 accordingly.

---

## 9. What Ferrous should adopt next (ranked)

**Ranking rule:** expected value = (GPU/CPU/PCIe bytes saved per frame × how often the case occurs) ÷
(risk × effort). Cheap, measured wins come first; structural changes are ordered by what they unblock.
Each entry names the rows it comes from and the test that should gate it.

| Rank | Adopt | From | Expected impact | Effort | Risk | Gate on |
|---:|---|---|---|---|---|---|
| 1 | **One NV12 picture per geometry, read by every encoder** (shared slot + fence/keyed-mutex ordering) instead of a per-encoder BGRA copy + video-processor blit. | 4.3, 4.5, 4.6, 5.2 | Removes 8.3 MB [14.7] of canvas copy and an 11.4 MB [20.2] VP blit per encoder per frame; 3 encoders at 60 fps ≈ 3.0 GB/s [5.3 GB/s] of VRAM traffic (est.). Also removes the biggest source of colour round-trip error (the VP's NV12 vs the compositor's). | M | M | Bit-exact (or documented ≤1 LSB) NV12 vs the VP blit on 200 frames; throughput unchanged (±3%); no new session teardown on source change (uses `reconfigure_plan`). |
| 2 | **Gate preview present on readiness** (waitable DXGI swapchain or an equivalent "skip present if the compositor is behind"). | 1.5, 7.4 | Prevents one occluded/slow window from stalling the frame clock for every output. Latency, not throughput. | M | L–M | Inject a 100 ms DWM stall (a busy window on the same adapter) and show frame-time p99 for the encoder path unchanged; preview drops frames instead. |
| 3 | **Texture-first program frame, stage 1**: canvas ring + `TextureFrame` view + preview/vcam read `view()`. | 1.1, 1.9 | Removes the BGRA readback from preview-on-another-device, vcam and any future GPU consumer; is the prerequisite for 4 and 5. | L | M–H | Memo/idle tests unchanged; PSNR ≥ 50 dB on the CPU path; no readback on a frame that only preview consumes (counter = 0). |
| 4 | **GPU transitions**: two textures + luma/matte pass writing the programme texture. | 2.11, [STREAM-PATH.md](STREAM-PATH.md) §10 item 3 | Removes a full-frame CPU blend, a readback and a re-compose per transition frame (1.6 [2.3] ms readback + 2–6 ms CPU, est.). | M | M | Every transition kind vs the CPU blend at PSNR ≥ 50; stingers and mattes included; encoder sees the blended frame in the same tick (no one-frame lag). |
| 5 | **GPU nested scenes and groups**: compose the child into a persistent texture, sample it in the parent. | 2.6, 2.7 | One CPU compose + 8.3 MB [14.7] upload per nested layer, on every frame the child changes (a static child is memoised today, so do not count it). Groups are imported as nested scenes, so this is common. | L | H | Alpha/premultiply and crop-of-nested-scene parity; memo invalidation keyed on the child's identity; measured PSNR ≥ 50 and a before/after frame time on a 3-level scene with a moving child. |
| 6 | **A readback ring**: 2–3 staging slots per view kind, map the oldest completed one. | 1.9 | Removes the remaining map wait for consumers that ask off-cadence (transition, studio preview, vcam catch-up). | M | M | Frame time p99 during a transition with an active encoder; no increase in peak readback memory beyond the cap. |
| 7 | **Virtual camera from NV12**: hand the camera worker the compositor's NV12 (scaled to 1920×1080 if needed) instead of BGRA. | 8.5, [STREAM-PATH.md](STREAM-PATH.md) §10 item 2 | −5.2 [−11.6] MB per due frame, ~156–350 MB/s at 30 fps, and ~2–4 ms of CPU conversion per due frame (est.). | S–M | L–M | Camera frames match the current BGRA→NV12 output at PSNR ≥ 48; the view policy requests 1920×1080 NV12 even when the canvas is another size. |
| 8 | **Fuse the last filter into the composite pass.** | 3.6 | One layer-sized target + one draw per filtered source per frame (~4 MB of bandwidth at 1080p, est.). | S | L | Filtered-layer pixel parity against the current two-pass result (exact where the shader is a copy); no regression for multiple filters. |
| 9 | **Encoder defaults: quarter-resolution multipass and 2 B-frames**, look-ahead off. | 5.4, [STREAM-PATH.md](STREAM-PATH.md) §9 | +7% measured throughput at 1080p for `qres`, slightly better VMAF; 2 B-frames is the compression default on real content. | XS | L | Re-run `stream_settings` on real footage (not `testsrc2`) before changing the default; keep the current values as a "latency" preset. |
| 10 | **GPU-resident media decode** (D3D11VA texture → `src_nv12`/shared NV12, no `av_hwframe_transfer_data`). | 4.9, 8.6 | Beats OBS: removes 8.3 MB down + 3.1 MB up per 1080p frame (est.) and the CPU readback wait for every media source. | M–H | H | Colour/range parity against the software decode on 3 clips (SDR, HLG, HDR); seek/flush behaviour; fallback to today's path when the decoder refuses. |
| 11 | **Browser sources that cost less than a PNG per frame**: pause the screencast when the layer is not visible, set the frame rate to what the layer needs, and take a GPU surface if the engine exposes one. | 4.8, 8.7 | A 1080p PNG/WebP decode is ~2–6 ms of CPU per frame (est.) plus an upload; hidden sources cost nothing at all. | S (pause/rate) / H (GPU surface) | L (pause) / M–H (surface) | A hidden browser source consumes 0 frames/s (counter); visible at 30 fps with no missed frames; visual parity for the surface path. |
| 12 | **A 16-pixel "close enough" shortcut** in scale selection: use the cheap path when the output is within 16 px of the canvas. | 6.1 | Skips the tap-heavy kernel where it cannot be seen; free. | XS | L | PSNR ≥ 55 between the shortcut and the kernel at 16 px and at 17 px (the boundary must switch). |
| 13 | **A session budget and a degradation policy**: count live NVENC sessions, warn before the driver limit, and define what stops (replay → extras → Link viewers) rather than failing with an opaque error. | 5.9 | Removes a class of "stream fails to start" support cases; no steady-state cost. | S | L | Start stream + record + replay + 2 Link viewers on a machine at the limit; the policy is logged and the primary output keeps running. |
| 14 | **HAGS-aware GPU priority**: detect HAGS, request high (not realtime) when it is on, and add `SetGPUThreadPriority`. | 7.1–7.3 | Scheduling latency under a saturated GPU; a log line that explains the choice. | XS | L | Compare dropped frames while a synthetic 99% 3D load runs, HAGS on and off. |
| 15 | **Pin encoder surfaces** (`DXGI_RESOURCE_PRIORITY_MAXIMUM`). | 4.11 | Removes eviction-driven hitches when VRAM is full. | XS | L | Fill VRAM with a 4K scene and show no re-upload spike after a 10-minute run. |
| 16 | **A scaled capture blit** when the canvas is smaller than the captured surface (4K monitor → 1080p canvas), instead of copying 4K and scaling in the compositor. | 8.8 | Saves a 4K texture (33 MB) and the composite's read of it; the copy becomes 4K read + 1080p write (est. −60% of the capture bandwidth). | M | M | Visual parity against the current path at the same canvas size; capture latency unchanged; HDR capture path unaffected. |
| 17 | **Throttle the idle UI repaint** (and the window present) when nothing changed; today `wake()` asks for a repaint at the UI cap continuously (`app/src/app.rs:84`), so a static scene still costs a window present + egui redraw (the preview *pass* is already skipped on a memo hit, `engine/lib.rs:3472`). | 1.6, 8.1 | Idle GPU work drops to the desktop-compositor baseline; the composer keeps its own cadence. | S | L | Idle GPU utilisation on a static scene (target: near the desktop baseline); the first frame after a change is not delayed; UI interactions still repaint immediately. |
| 18 | **A deinterlace pass** (discard/blend/Yadif) for interlaced capture sources. | 2.10 | Feature parity; one full-frame pass when enabled. | M | M | Field order and motion on a real interlaced capture; disabled path is byte-identical to today. |
| 19 | **P010 / 10-bit output** — only if HDR output is also funded. | 6.4, 3.9 | Nothing today; it is a prerequisite for HDR. | L | H | Do not start without an HDR product decision and a bandwidth budget. |
| 20 | **Counters in Stats**: passes, readbacks, GPU copies, bytes read back, per frame and per second. | 8.10, §11 | Makes every win and regression above visible without a profiler; also the guardrail for 3/4/5. | S | L | The numbers match a RenderDoc/PIX capture on the scenarios in §11.3 and Appendix A. |

**Not ranked, deliberately:** anything that adds a second scene evaluation (per-output mixes, per-cell
multiview, studio at full size). Those are OBS costs, not OBS wins (§8).

---

## 10. Do not copy

Short list; the reasoning is in §8.

1. **Always-composite every tick.** OBS never idles; Ferrous's memo + `main_idle` is its best asset.
2. **Live multiview cells** that render every scene and mark it "showing".
3. **Studio Mode's full-resolution program + live preview pair** (and scene duplication to get it).
4. **Per-output scene mixes** for different output sizes (OBS re-renders the scene per mix).
5. **Media hardware decode that reads back to system memory** — go the other way, with `src_nv12`.
6. **Browser sources at canvas FPS that never sleep when hidden.**
7. **Projectors that re-render a scene or source** at display rate instead of sampling a viewport pass.
8. **HDR by default** (RGBA16F canvas, tone map, 10-bit encode) without its own budget.
9. **The full-quality encoder ladder by default** (P7/UHQ/full-res multipass/4 B-frames/look-ahead on)
   — measured to cost 13% throughput for ~0.03% SSIM ([STREAM-PATH.md](STREAM-PATH.md) §6).
10. **Item render targets for crop and scale filters** — Ferrous already gets this for free in the
    layer shader; adding targets to "match OBS" would be a regression.
11. **`SetMaximumFrameLatency(16)`-style workarounds** for a present model Ferrous does not have.
12. **A 10-texture pool that still copies per encoder.** Adopt the pool and the swap; skip the copy
    (that is rank 1, not the 10-texture part).

---

## 11. How to verify any of this

### 11.1 Measure the budget, not just fps

Ferrous is 3–5× faster than real time on encode ([STREAM-PATH.md](STREAM-PATH.md) §4.2), so fps will
not move for most of §9. The metrics that will:

| Metric | Where it comes from today | What it should show |
|---|---|---|
| GPU pass ms (composite, NV12, filters) | timestamp queries, gated by `timings_wanted` (`engine/lib.rs:2596`) | unchanged or lower; a regression means the change added a pass |
| Readbacks per frame and bytes | `Nv12Stats` (`engine/lib.rs:552`), conversion counters (`gpu.rs:387`), readback slot state (`gpu.rs:2940 Nv12Pending`) | zero for GPU-only consumers; 3.1/5.5 MB when a byte consumer exists |
| GPU copies per frame | not counted today; add (rank 20) | one per encoder before rank 1, one total after |
| PCIe bytes/s | derived from readbacks + copies | 0 for in-process encodes; 186 MB/s each way only for FFmpeg outputs at 1080p60 |
| Frame-time p99 / dropped frames | engine stats | the point of ranks 2, 6, 14, 15 |
| CPU time per frame | existing profiler | ranks 7, 8, 11, 16 |

### 11.2 The comparison protocol that has worked here

Every structural change in this tree so far was accepted on **quality + timing together**, not on
architecture: PSNR/SSIM against the old path, then wall time, then a hardware regression test. Keep
that:

1. Capture 200 frames of a deterministic source (the existing `testsrc2` + noise, plus one real clip).
2. Compute PSNR/SSIM of the new path against the old one, per plane for NV12.
3. Time 900 frames, report ms/frame and p99.
4. Keep a gated (`--ignored`) test for the hardware path, like `crates/ferrous-nvenc/tests/stream_settings.rs`.

### 11.3 Pass and copy accounting to check against

Use these as the expected shape of a PIX/RenderDoc capture; a change that does not match the table is
either a bug or a new cost.

| Scenario (1080p60) | OBS passes | Ferrous passes today | Ferrous after ranks 1–5 |
|---|---|---|---|
| 10 plain layers, preview on, 1 NVENC output | 10 item draws + 1 preview blit + 2 NV12 = **13 draws**, 1 GPU copy | 1 composite pass (10 draws) + 1 preview pass + 2 NV12 = **12 draws**, 1 BGRA copy + 1 VP blit | 12 draws, **0 extra copies** (the encoder reads the 3.1 MB NV12 slot) |
| + a second NVENC output, same size | +1 GPU copy | +1 BGRA copy + 1 VP blit | +0 copies (shared slot) |
| + a cropped item | +1 item target + 1 blit (OBS allocates for crop) | +0 (UV math) | +0 |
| + a Lanczos-scaled item | +1 item target + 1 filter blit | +0 (inline kernel) | +0 |
| + a nested scene | +1 child render (GPU), +1 sample | +1 CPU compose + 1 upload | +1 GPU child render |
| During a transition | 2 child renders into texrenders + 1 blend (GPU) | CPU blend + readback + upload + re-compose | 2 child renders + 1 blend (GPU) |
| Preview only (no output) | full composite every tick | memo/idle: often **0 passes** | 0 |

OBS's column is derived from the code paths, not a capture †. Treat both columns as order-of-magnitude
and verify with a profiler before quoting them.

---

## 12. Sources

**OBS Studio 31.0.0** (tag `31.0.0`; every line number above is from this tag). `32.0.0` was diffed for
the files this document depends on: `obs-video.c` is identical apart from a typo in `WIN32_MEAN_AND_LEAN`;
`obs-scene.c`/`obs-source.c`/`obs-encoder.c` change for the multi-canvas work, not for the item/source
render paths described here; `obs-display.c` only changes the Apple Silicon clear colour. All Windows
paths are D3D11/DXGI; other backends share the `gs_*` contract but were not read.

- Render loop, conversions, staging, pacing: [`libobs/obs-video.c`](https://github.com/obsproject/obs-studio/blob/31.0.0/libobs/obs-video.c)
- Encode pool and GPU encode thread: [`libobs/obs-video-gpu-encode.c`](https://github.com/obsproject/obs-studio/blob/31.0.0/libobs/obs-video-gpu-encode.c)
- Mix texture set and main-texture render: [`libobs/obs.c`](https://github.com/obsproject/obs-studio/blob/31.0.0/libobs/obs.c), [`libobs/obs-internal.h`](https://github.com/obsproject/obs-studio/blob/31.0.0/libobs/obs-internal.h)
- Scene, items, texrender decision: [`libobs/obs-scene.c`](https://github.com/obsproject/obs-studio/blob/31.0.0/libobs/obs-scene.c)
- Sources, filters, async, colour space: [`libobs/obs-source.c`](https://github.com/obsproject/obs-studio/blob/31.0.0/libobs/obs-source.c)
- Transitions: [`libobs/obs-source-transition.c`](https://github.com/obsproject/obs-studio/blob/31.0.0/libobs/obs-source-transition.c)
- Deinterlace: [`libobs/obs-source-deinterlace.c`](https://github.com/obsproject/obs-studio/blob/31.0.0/libobs/obs-source-deinterlace.c)
- Encoder attach and per-size mixes: [`libobs/obs-encoder.c`](https://github.com/obsproject/obs-studio/blob/31.0.0/libobs/obs-encoder.c)
- Displays and present: [`libobs/obs-display.c`](https://github.com/obsproject/obs-studio/blob/31.0.0/libobs/obs-display.c)
- Texrender reuse: [`libobs/graphics/texture-render.c`](https://github.com/obsproject/obs-studio/blob/31.0.0/libobs/graphics/texture-render.c)
- Effect parameter diffing: [`libobs/graphics/effect.c`](https://github.com/obsproject/obs-studio/blob/31.0.0/libobs/graphics/effect.c)
- D3D11 device, swapchain, state cache, priority, present gating: [`libobs-d3d11/d3d11-subsystem.cpp`](https://github.com/obsproject/obs-studio/blob/31.0.0/libobs-d3d11/d3d11-subsystem.cpp)
- D3D11 duplication: [`libobs-d3d11/d3d11-duplicator.cpp`](https://github.com/obsproject/obs-studio/blob/31.0.0/libobs-d3d11/d3d11-duplicator.cpp)
- WGC capture: [`libobs-winrt/winrt-capture.cpp`](https://github.com/obsproject/obs-studio/blob/31.0.0/libobs-winrt/winrt-capture.cpp)
- Game capture (shared texture): [`plugins/win-capture/game-capture.c`](https://github.com/obsproject/obs-studio/blob/31.0.0/plugins/win-capture/game-capture.c)
- Pacing and sleep: [`libobs/util/platform-windows.c`](https://github.com/obsproject/obs-studio/blob/31.0.0/libobs/util/platform-windows.c)
- NVENC defaults and texture hand-off: [`plugins/obs-nvenc/nvenc.c`](https://github.com/obsproject/obs-studio/blob/31.0.0/plugins/obs-nvenc/nvenc.c), [`plugins/obs-nvenc/nvenc-d3d11.c`](https://github.com/obsproject/obs-studio/blob/31.0.0/plugins/obs-nvenc/nvenc-d3d11.c)
- QSV defaults: [`plugins/obs-qsv11/obs-qsv11.c`](https://github.com/obsproject/obs-studio/blob/31.0.0/plugins/obs-qsv11/obs-qsv11.c)
- AMF defaults and downshift: [`plugins/obs-ffmpeg/texture-amf.cpp`](https://github.com/obsproject/obs-studio/blob/31.0.0/plugins/obs-ffmpeg/texture-amf.cpp)
- Media decode readback: [`shared/media-playback/media-playback/decode.c`](https://github.com/obsproject/obs-studio/blob/31.0.0/shared/media-playback/media-playback/decode.c)
- Image, text and scale filter sources: [`plugins/image-source/image-source.c`](https://github.com/obsproject/obs-studio/blob/31.0.0/plugins/image-source/image-source.c), [`plugins/text-freetype2/text-freetype2.c`](https://github.com/obsproject/obs-studio/blob/31.0.0/plugins/text-freetype2/text-freetype2.c), [`plugins/obs-filters/scale-filter.c`](https://github.com/obsproject/obs-studio/blob/31.0.0/plugins/obs-filters/scale-filter.c)
- Frontend, preview, studio mode, projectors: [`UI/window-basic-main.cpp`](https://github.com/obsproject/obs-studio/blob/31.0.0/UI/window-basic-main.cpp), [`UI/window-basic-main-transitions.cpp`](https://github.com/obsproject/obs-studio/blob/31.0.0/UI/window-basic-main-transitions.cpp), [`UI/window-basic-preview.cpp`](https://github.com/obsproject/obs-studio/blob/31.0.0/UI/window-basic-preview.cpp), [`UI/multiview.cpp`](https://github.com/obsproject/obs-studio/blob/31.0.0/UI/multiview.cpp), [`UI/window-projector.cpp`](https://github.com/obsproject/obs-studio/blob/31.0.0/UI/window-projector.cpp), [`UI/qt-display.cpp`](https://github.com/obsproject/obs-studio/blob/31.0.0/UI/qt-display.cpp)
- Browser (submodule commit `a76b4d8`): [`browser-client.cpp`](https://github.com/obsproject/obs-browser/blob/a76b4d8810a0a33e91ac5b76a0b1af2f22bf8efd/browser-client.cpp), [`obs-browser-source.cpp`](https://github.com/obsproject/obs-browser/blob/a76b4d8810a0a33e91ac5b76a0b1af2f22bf8efd/obs-browser-source.cpp)

Official documentation and vendor material:

- Backend design (threads, output channels): <https://obsproject.com/docs/backend-design.html>
- Rendering graphics (effects, sources, filters): <https://obsproject.com/docs/graphics.html>
- Encoding performance troubleshooting: <https://obsproject.com/kb/encoding-performance-troubleshooting>
- GPU selection guide: <https://obsproject.com/kb/gpu-selection-guide>
- Advanced NVENC options: <https://obsproject.com/kb/advanced-nvenc-options>
- NVENC application note (session limits, look-ahead/multipass engines): <https://docs.nvidia.com/video-technologies/video-codec-sdk/13.0/nvenc-application-note/index.html>

Ferrous documents this catalogue builds on:

- [OBS-RENDERING.md](OBS-RENDERING.md) — the narrative version of §1–§8.
- [STREAM-PATH.md](STREAM-PATH.md) — measured readback costs, the NVENC settings matrix, the recommended default.
- [TEXTURE-FIRST-FRAME.md](TEXTURE-FIRST-FRAME.md) — the frame representation ranks 3/4/5 need.
- [PERFORMANCE-AUDIT.md](PERFORMANCE-AUDIT.md) — Ferrous's own per-frame costs.
- [ENCODER-SHARING.md](ENCODER-SHARING.md) — session sharing, worker priority, split-frame.

---

## Appendix A — the numbers used above

All conversions assume 8-bit BGRA and NV12 at BT.709 limited range, and the readback bandwidth measured
in [STREAM-PATH.md](STREAM-PATH.md) §4.1 (5.2 GB/s at 1080p, 6.3 GB/s at 1440p).

| Quantity | 1920×1080 | 2560×1440 |
|---|---:|---:|
| BGRA frame | 8.29 MB | 14.75 MB |
| NV12 frame | 3.11 MB | 5.53 MB |
| NV12 as a share of BGRA | 37.5% | 37.5% |
| BGRA readback (measured) | 1.58 ms | 2.33 ms |
| NV12 readback (est., 37% of bytes) | ~0.6 ms | ~0.9 ms |
| Canvas→slot BGRA copy (GPU) | 8.29 MB | 14.75 MB |
| BGRA→NV12 video-processor blit (GPU) | 8.29 + 3.11 MB | 14.75 + 5.53 MB |
| One NV12 conversion (Y+UV passes, GPU) | 2 × 8.29 read + 3.11 write | 2 × 14.75 + 5.53 |

Derived per-frame savings for rank 1 (in-process encoders, N encoders):

| Encoders | 1080p | 1440p |
|---|---:|---:|
| 1 | 5.18 MB + 1 blit | 9.22 MB + 1 blit |
| 2 | 10.36 MB + 2 blits | 18.44 MB + 2 blits |
| 3 | 15.54 MB + 3 blits | 27.66 MB + 3 blits |

At 60 fps, rank 1 with 3 encoders removes ~0.93 GB/s [1.66 GB/s] of canvas-copy traffic and three
video-processor blits (a further ~2.05 GB/s [3.65 GB/s] of read+write traffic) — about **3.0 GB/s
[5.3 GB/s] in total** (est.). That is the number to measure first, because it is the largest single
item in this catalogue that does not require changing the frame representation.
