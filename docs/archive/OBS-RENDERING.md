# How OBS Studio renders a frame, and why its GPU cost is low

> **Ported from `main` (`ef4db1b`), 2026-12-09.** The OBS analysis stands. The Ferrous column (§9)
> and the candidate list (§10) are a 1.1.2 snapshot and have moved: encoder groups now do one canvas
> copy and one NV12 conversion per group, so "one copy + video-processor pass per encoder" and its
> P0-2 are done (B1, `ferrous-nvenc/src/fabric.rs`); multiview publishes one GPU sheet instead of
> CPU `preview_rgba` thumbnails; a 4K canvas behind a 1080p encoder composes at 1080p (E2), and a
> configured vertical canvas with no consumer is no longer composed (gate landed, one isolated A/B
> still owed). One row was already wrong when written and is still wrong in §9: timestamp queries
> are opt-in (`set_timestamp_collection`), never resolved per composition - see
> RENDERER-MICRO-AUDIT §8 item 5. The texture-first frame (P0-1) is still the open structural item.
> For today's pass list `AUDIT-GPU-PASSES.md` is authoritative; this document remains the authority
> on why OBS is cheap.

**Scope:** OBS Studio 30.x/31.x on Windows/D3D11, read from the `31.0.0` source tag with spot checks
against 30.0.0/30.2.3. This is a technique analysis, not copied code; OBS is GPL-2.0-or-later and
nothing here is vendored. Line numbers are 31.0.0.

The companion Ferrous audit is [PERFORMANCE-AUDIT.md](PERFORMANCE-AUDIT.md). This document explains
the OBS design first, then maps Ferrous onto it and lists the changes that would matter most.

---

## 1. The short version

OBS is cheap mostly because of **topology**, not a single setting:

1. **One composite per video frame.** The scene graph is evaluated once into one canvas texture.
2. **Every consumer reads that one result.** Normal preview is a textured-quad blit of the canvas;
   stream, record and replay attach encoders to the same `video_t` frame. They do not re-render the
   scene.
3. **The frame is a GPU texture, not pixels.** Preview and GPU encoders never read it back. Only a
   CPU encoder (x264/FFmpeg raw) stages and maps it.
4. **GPU encoding is pooled and off-thread.** Ten shared NV12/P010 textures are recycled; a keyed
   mutex hands one texture to several encoders; if the encoder is behind, OBS duplicates the last
   frame instead of blocking the compositor.
5. **Most scene items draw directly.** An offscreen render target is allocated only for crop, a
   per-item scale filter, non-default blending, sRGB-off, or a nested scene.
6. **The last filter in a chain can bypass its render target**, and disabled filters draw nothing.
7. **A late frame is duplicated, not re-rendered.** The graphics thread never tries to catch up.
8. **Defaults are mid-range:** P5 NVENC, quarter-resolution multipass, two B-frames, bounded
   look-ahead, 8-bit NV12, SDR unless HDR is asked for.

Two honest corrections to the usual story:

- **OBS never idles.** The main mix renders every graphics tick even with preview off, no stream and
  no recording. "Preview off" removes the preview blit/present and UI overlays, not the scene
  composite. Its idle GPU use is low, not zero.
- **"Zero-copy" means zero CPU copies and zero readbacks**, not zero GPU copies. Every hardware
  encoder still does one device-to-device copy from the shared frame into its registered surface.

---

## 2. The frame pipeline

### 2.1 Threads

| Thread | Job |
|---|---|
| **graphics thread** | The frame clock. Ticks sources, renders every active mix, draws and presents every enabled display. All GPU commands are serialised here (or through the graphics-context lock). |
| **video-io thread** | Drains the CPU frame ring and calls each raw encoder's `receive_video` callback. |
| **GPU encode thread** | Pops shared texture frames and calls each texture encoder's `encode_texture`. |
| UI thread | Mutates scenes/sources and creates/resizes displays; never drives a frame. |
| Capture/decode threads | Produce frames into sources; they never render the scene. |

`obs_graphics_thread_loop()` does, in order:

```
update_active_states()      raw_active / gpu_encoder_active per mix
gs_begin_frame()
tick_sources()              source ticks, async frame selection, transition state
output_frames()             for each active mix: render the scene, then scale/convert/encode
render_displays()           preview/projector swapchains: blit the canvas, present
execute_graphics_tasks()
video_sleep()               pace to the fixed frame interval; count missed intervals
```

### 2.2 Tick vs render

- **Tick** runs without the graphics context. It selects the newest async frame, advances
  transitions, resets per-frame render-target flags, and calls the plugin's `video_tick`. No GPU
  work is allowed here.
- **Render** does all GPU work. `obs_source_video_render()` dispatches to filters, a plugin
  `video_render`, a deinterlace pass, or the async blit. A source is a small state machine with a
  draw callback, not a frame object.

This split is why a capture source can drop frames on its own thread without stalling the
compositor, and why the render path never waits on source state.

### 2.3 Outputs are push, not pull

Outputs register on a mix. Starting an encoder increments `raw_active` (CPU path) or
`gpu_encoder_active` (texture path). The graphics thread checks those counters each tick:

- **CPU path:** render → scale → colour-convert to Y/UV → `CopyResource` into a staging surface →
  map the *previous* frame (two staging sets) → video-io ring → encoder.
- **GPU path:** render → scale if needed → convert to NV12/P010 → pool swap → keyed mutex → GPU
  encode thread → encoder.

No consumer asks the scene for a frame. That is the structural reason a second output costs an
encoder, not a second scene render.

---

## 3. Scene rendering

### 3.1 A scene is a source

There is no `obs_scene_render()` in the public API. A scene is a source with
`OBS_SOURCE_TYPE_SCENE` and a `video_render` callback. Rendering a scene means rendering its source.

`scene_video_render()`:

1. Locks the scene and prunes removed items.
2. Recomputes item transforms only when the item, its source size, or the canvas size changed.
3. Pushes a clean blend state.
4. Walks items bottom-to-top and draws each visible item. Hidden items with no active hide
   transition are skipped entirely.
5. Pops the blend state.

### 3.2 The texrender decision (the important optimization)

An item is drawn **directly into the parent target** — one draw, the sampler does the scaling —
unless one of these is true:

- manual crop or bounds-crop;
- a per-item scale filter (bicubic/lanczos/area);
- non-default blend mode, or sRGB-off;
- the item is a nested scene.

Only then does OBS allocate/reuse an item render target, render the source into it, and blit the
result. The render target is **persistent** and only resized when the item size changes; a per-frame
flag prevents rendering the same target twice in one frame.

Consequence: "scale a source down" is normally free on the GPU. "Crop it" or "apply Lanczos" costs
one full-size offscreen pass.

### 3.3 Nested scenes

A nested scene is always a texrender. The child scene renders into the item's texture at the child
scene's current pixel size, and the parent samples that texture with the item transform. The child
does not re-render per parent draw, and the parent does not read the child back to the CPU.

This is the piece Ferrous still does on the CPU (see §9).

### 3.4 Filters

A filter chain is a sequence of shader passes. Two optimizations matter:

- **Bypass:** if a filter is the last in the chain, its target is its parent, the parent is a normal
  source (not custom-draw/async), and colour spaces match, the filter renders the parent **directly
  through its effect**. One draw instead of a render target + two draws.
- **Skip:** a disabled or zero-size filter calls `obs_source_skip_video_filter()` and draws the
  target with no passes.

A chain of N filters on a normal source therefore costs N draws and N−1 render-target binds. On an
async/custom-draw source, bypass is impossible, so it costs N+1 draws.

### 3.5 Draws and state

OBS has no cross-source batching or instancing. Each sprite is a 4-vertex tristrip from a shared
dynamic vertex buffer; a plain source is one draw. What it does have is aggressive state caching:

- render-target binds, textures, samplers, shaders, blend/raster/depth state are only re-bound when
  they actually change;
- state objects are interned, so a repeated blend state costs a `memcmp`;
- effect parameters are compared before upload and only changed parameters are written;
- every texture has linear and sRGB views, so sRGB conversion is a view selection, not a pass.

A 1080p SDR scene with ten plain items, NV12 output at canvas size and preview on is roughly:
10 item draws + 2 NV12 plane passes + 1 preview blit = **13 draws**. That is the order of magnitude;
it is not a measured GPU trace.

---

## 4. Textures and copies

### 4.1 The texture set

| Texture | Format | Purpose |
|---|---|---|
| `render_texture` | BGRA, or RGBA16F for HDR | The canvas. Cleared once per frame. |
| `output_texture` | same as canvas, output size | Scaled copy, **skipped when output == canvas**. |
| `convert_textures` | Y/UV or Y/U/V planes | NV12/I420/P010 conversion. |
| `copy_surfaces` (2 sets) | staging | CPU readback for raw encoders. |
| `gpu_encoder_avail_queue` (10) | shared NV12/P010 | Texture-encoder pool. |
| per-source `async_textures`/`async_texrender` | source format | Async upload/conversion. |
| per-item `item_render`, per-filter `filter_texrender` | RGBA/BGRA | Offscreen item/filter passes. |

All of these are created at video reset or on a format/size change. The steady state allocates
nothing per frame.

### 4.2 Async sources are RAM, not textures

`obs_source_frame` is `uint8_t *data[]`. `obs_source_output_video()` copies every plane into a pooled
frame (one CPU copy), then the render tick uploads the selected frame (a second CPU copy through a
mapped texture, or a shader pass for YUV). So a webcam/capture-card async source costs **two CPU
copies plus the upload**.

A GPU-resident producer cannot use that API. It must be a `CUSTOM_DRAW` source that owns a
`gs_texture_t` and draws it in `video_render`. That is exactly what the Windows capture paths do.

### 4.3 Capture paths

| Path | Producer → OBS | CPU copy | GPU copy |
|---|---|---|---|
| Game capture, shared texture | game hook shares a D3D11 texture; OBS opens the handle | 0 | 1 in the game |
| Game capture, shared memory | hook writes shared memory | 1 + readback in the hook | 0 |
| Monitor capture (DXGI duplication) | `AcquireNextFrame` → `CopyResource` into an OBS texture | 0 | 1 |
| Window capture (WGC) | frame pool surface → `CopyResource` into an OBS texture | 0 | 1 |
| Browser (CEF accelerated paint) | CEF NT shared texture, opened by OBS | 0 | 0 |

The WGC source even carries a comment that an SRV would avoid its copy. OBS accepts one GPU copy
because WGC hands over a resource, not a shader-read view.

### 4.4 Hardware decode

OBS 31 has **no GPU-resident decoded-media path**. The decoder may run on the GPU (`d3d11va`,
`cuda`, `qsv`), but `av_hwframe_transfer_data` copies the frame back to system memory, then it goes
through the async cache copy and upload. That is the largest copy OBS leaves on the table.

### 4.5 Encoder handoff

When a texture encoder starts:

1. Ten shared NV12/P010 textures are created.
2. Each frame, `queue_frame()` **swaps pointers** between the mix's converted textures and a free
   pool texture. No copy.
3. The shared handle and a keyed-mutex key go to the GPU encode thread.
4. Each encoder opens the shared resource, acquires the key, copies into its own registered surface,
   releases the next key, and encodes.

The key sequence lets several encoders read one texture in turn without copying it between them.
Each encoder still pays one GPU copy; the win is zero CPU copies, zero readbacks, and no compositor
stall.

### 4.6 Conversion, scaling, deinterlace

All are shader passes:

- RGB → NV12/P010: one pass per plane (2 for NV12, 3 for I420/I010).
- Scaling: one pass, **only when output size differs**. Within 16 px of the target OBS uses the cheap
  default effect; below half size it uses a low-resolution bilinear effect even if the user picked
  Lanczos, because higher-order filters cannot sample enough pixels.
- YUV → RGB: one pass, selected by format and colour space.
- HDR → SDR: one tone-map/multiply pass.
- Deinterlace: one pass with current+previous textures.

---

## 5. What one frame costs

Assumptions: 1080p SDR canvas, NV12 output at canvas size, one visible source, preview on.

| Path | CPU copies | GPU copies | Full-frame passes |
|---|---:|---:|---:|
| Static image/colour/text | 0 | 0 | 1 |
| Async BGRA source | 2 | 0 | 1 |
| Async NV12 source | 2 | 0 | 2 |
| Media, software decode | 2 | 0 | 2 |
| Media, hardware decode | 2 + readback | 0 | 2 |
| Game capture, shared texture | 0 | 1 (in game) | 1 |
| Monitor/WGC capture | 0 | 1 | 1 |
| Browser, CEF accelerated | 0 | 0 | 1 |
| N-filter chain, normal source | 0 | 0 | N |
| Nested scene | 0 | 0 | child items + 1 |
| NVENC/QSV/AMF, 1080p→1080p | 0 | 1 per encoder | 3 (main + Y + UV) |
| NVENC/QSV/AMF, 1080p→720p | 0 | 1 per encoder | 4 (+ scale) |
| x264/FFmpeg raw | 2 + readback | 1 | 3 |
| Preview | 0 | 0 | +1 |
| Second output, same settings | 0 | 0 extra | 0 extra |
| Second output, different size | 0 | 1 per encoder | +1 scale + 2 convert |

The scene is rendered **once** for all of those consumers. That is the whole trick.

---

## 6. What OBS deliberately avoids

1. Re-rendering the scene for preview.
2. Reading frames back for preview or GPU encoding.
3. Re-uploading static images/text/glyphs.
4. Re-uploading unchanged async frames.
5. Offscreen render targets for items that do not need them.
6. The last filter's render target when it can render directly.
7. Allocating GPU resources per frame.
8. Making the compositor wait for an encoder.
9. Drawing hidden scene items.
10. A scale pass when output size equals canvas.
11. Re-rendering the scene for a second output at a different size.
12. Catching up after a late frame.
13. Clearing passes that fully overwrite their target.

---

## 7. What OBS does not avoid (do not copy these)

- **It never idles.** The main mix renders every tick even with no preview and no output.
- **Studio Mode renders two scenes** (program + live preview) and keeps both active.
- **Multiview live-renders every scene cell every frame** and marks every scene "showing", so hidden
  scenes' captures/decoders/browsers can run.
- **Source/scene projectors live-render their source** every display frame; a scene projector is a
  full extra scene evaluation.
- **Virtual camera in Preview/Scene/Source mode** creates a second view/mix and renders it.
- **Hardware media decode still round-trips through RAM.**
- **Browser sources default to canvas FPS and stay alive when hidden** unless "Shutdown Source When
  Not Visible" is enabled.
- **HDR doubles render-target bandwidth** (RGBA16F) and adds tone mapping and 10-bit encode.
- **Capture is full resolution**; a 4K monitor is copied at 4K even for a 1080p canvas.
- **NVENC look-ahead and adaptive quantization use CUDA**, and QSV's "normal" latency sets a
  60-frame look-ahead for CBR/VBR AVC. They are on by default.
- **No automatic warning** that a filter or item scale filter is adding a full-size pass.

Ferrous already beats OBS on the first item: the memo and preview gating stop composition when
nothing changed. The goal is to keep that and adopt the texture/encode topology.

---

## 8. The settings and topology levers

- **Preview off** removes the preview blit, present, HDR tone map and UI overlays. It does not stop
  the scene composite.
- **Minimized/tray-hidden** disables the preview display. **Covered by another window** does not.
- **Base (canvas) resolution is the expensive knob.** Output resolution is applied after
  compositing; lowering only output saves scale and encode, not scene cost.
- **Preview scaling** changes the blit size, not the scene cost. "Scale to window" is much cheaper
  than 100% of a 4K canvas.
- **Frame rate is a hard cap.** A late frame becomes a duplicated frame; OBS does not render extra
  frames to catch up.
- **Encoder defaults** (NVENC): P5 preset, HQ tuning, quarter-resolution multipass, two B-frames,
  look-ahead depth 8 when supported, AQ strength 8, CBR streaming / CQP recording, 8-bit NV12.
  P7/UHQ/full-resolution multipass/high look-ahead are the expensive end.
- **Capture rate:** game capture defaults to 2× the OBS frame interval and can be limited to 1×;
  desktop duplication acquires once per OBS tick; WGC follows the compositor unless a minimum
  update interval is set (OBS does not set one).
- **GPU selection:** OBS renders on one adapter. Windows' per-app graphics preference decides which
  one; cross-adapter capture is a copy or a fallback.
- **HDR** is opt-in and expensive; SDR/NV12 is the cheap default.

---

## 9. Ferrous today, compared with OBS

Ferrous's pipeline is mapped in detail in the audit. The summary:

| Area | OBS | Ferrous 1.1.2 |
|---|---|---|
| Unit of the frame | GPU texture (`render_texture`) | CPU BGRA `VideoFrame`; GPU textures are special cases (`gpu`, `src_nv12`) |
| Scene composite | Once per mix per tick, always | Once per frame when needed; memo + `main_idle` can skip entirely |
| Preview | Blit of the canvas texture | Window-texture path exists; otherwise a preview pass + RGBA readback |
| Stream/record | Encoders on the same texture; one conversion for all | In-process NVENC is zero-copy; FFmpeg outputs read back BGRA or NV12 per output |
| Per-encoder cost | One shared conversion, one GPU copy per encoder | One canvas→slot copy + D3D11 VP conversion **per encoder** |
| Transitions | Shader passes between textures | CPU full-frame blend, then upload/recompose for encoders |
| Nested scenes | GPU texrender sampled by the parent | CPU compose + upload (single-item path is now bounded/pass-through) |
| Multiview | Live-renders N scenes, no CPU downscale | One full-canvas compose + CPU `preview_rgba(360)` on the render thread |
| Source projector | Draws the source into the projector viewport | Canvas compose + BGRA→RGBA rows on the render thread |
| Virtual camera | Program mode uses the main mix; other modes render a second mix | CPU BGRA→NV12 1080p30 on a worker |
| Capture | Shared texture (game), 1 GPU copy (WGC/DDA), CEF shared texture (browser) | WGC shared D3D11 ring (no CPU unless needed); browser decodes PNG/WebP per frame |
| Media decode | HW decode then readback | MF decode then staging readback (parity) |
| Link GPU | Encoder packets straight to the muxer | NVENC packets wrapped in MPEG-TS and re-scanned in the sender |
| Timestamp queries | None per frame | Resolve + 2 copies + map on every composition when supported |
| Static assets | Upload once | Images/text upload once; test pattern re-uploads every frame |

What Ferrous already does better or differently:

- **Idle:** memoisation and `main_idle` stop composition when nothing changed; OBS never idles.
- **Preview gating:** previews compose only when due and shown; hidden projectors/multiview stop
  engine work.
- **Capture:** the WGC shared ring avoids the CPU readback unless a CPU consumer exists.
- **Nested single-item:** bounded composition is measured 3.7–5.1× faster at PSNR ≥53 dB.
- **Resource bounds:** frame pools, encoder slots, Link budgets, job object for children.

The structural gap is the **process boundary and the frame type**: OBS's normal frame is a texture
owned by one compositor, so every consumer can sample it. Ferrous's normal frame is bytes, and the
FFmpeg subprocess outputs need bytes. That is why Ferrous reads back, and why the in-process NVENC
path exists as an exception.

---

## 10. Where Ferrous can win

Ordered by expected effect per risk. These are candidates, not commitments; each needs the same
PSNR/SSIM + timing evidence the nested-scene change got.

### P0 — structural

1. **Make the program picture a texture with optional views.** A `VideoFrame` variant that is a GPU
   texture plus optional CPU/NV12 views would let preview, vcam, projectors, transitions and nested
   scenes sample it instead of asking for BGRA. This is the single change that removes the most
   readbacks. It is also the largest and should be staged behind the existing CPU path.
2. **Share one NV12 conversion and one canvas copy across encoders.** OBS converts once and gives
   every encoder the same texture. Ferrous copies the canvas and runs a video-processor pass per
   encoder. Two or three encoders at 1440p make this measurable.
3. **Blend transitions on the GPU.** A two-texture + luma pass writes the transition result into a
   texture the encoders can consume, removing the CPU full-frame blend, re-upload and re-compose.
4. **Render nested scenes into a GPU target.** The parent samples the child texture; no CPU compose
   or upload. Alpha/premultiply and format handling are the hard parts.
5. **Drive projectors and multiview through the GPU preview pass at viewport size.** Removes the
   full-canvas compose + CPU downscale on the render thread.
6. **Gate timestamp queries on `FERROUS_PERF_LOG`/Stats.** No query resolve, copies or map when no
   one reads them.

### P1 — high value, contained

7. **Feed the virtual camera from a GPU NV12 frame at the camera cadence**, not a CPU BGRA→NV12
   conversion at 1080p30.
8. **Take a browser shared texture** (CEF/WebView2 accelerated surface) instead of decoding PNG/WebP
   screencast frames and swapping channels on the CPU.
9. **Frame Link video as NAL units** instead of MPEG-TS + re-scan in the sender; removes a mux, a
   scan and per-client copies.
10. **Keep the GPU NV12 path when output size differs from canvas** by scaling on the GPU to the
    output size, instead of falling back to BGRA readback + CPU scale.
11. **Cache the test-pattern frame** and trim spare/filter pools after a resize.
12. **Release the `shared.links` lock before composing a Link Scene.**

### P2 — defaults and policy

13. **Review encoder defaults** against OBS's mid-range baseline: preset, multipass, look-ahead,
    AQ, B-frames. Consider automatic downshift when throughput is insufficient (AMF does this).
14. **Keep capture at the canvas rate** (already true) and avoid re-capturing when nothing consumes
    the frame.
15. **Treat HDR as opt-in** and measure the RGBA16F bandwidth cost separately.

Do **not** copy OBS's idle compositing, live multiview thumbnails, Studio-Mode double render, or
media hardware-decode readback. Ferrous is already better on the first, and the other three are
known OBS costs.

---

## 11. Caveats

- Draw counts and pass counts are derived from the code paths, not from a RenderDoc/PIX capture.
  They are order-of-magnitude.
- OBS line numbers are 31.0.0. The architecture is the same in 30.2.x, but `can_reuse_mix_texture`
  is 30.2+/31.x, not 30.0.
- "Zero-copy" is this document's framing. OBS says "raw video data via RAM" and "texture-based
  encoding".
- Why OBS's hardware encoders copy the shared texture instead of registering it directly is not
  documented; the copy is verified, the reason is inference.
- The browser shared-texture path depends on CEF build flags and the obs-browser submodule.
- Non-D3D11 backends share the `gs_*` contract but were not read; `gs_flush` being non-blocking is
  D3D11-specific.

## 12. Sources

OBS 31.0.0 source (GitHub, `obsproject/obs-studio` tag `31.0.0`):

- `libobs/obs-video.c` — graphics loop, tick, main texture, scale/convert/stage, frame pacing,
  mix reuse, GPU queue.
- `libobs/obs-video-gpu-encode.c` — encode pool and GPU encode thread.
- `libobs/obs-scene.c` — scene render, item transforms, texrender decision, nested scenes.
- `libobs/obs-source.c` — render dispatch, filters and bypass, async upload, colour space.
- `libobs/obs-encoder.c` — encoder attach, GPU rescale mixes, texture capability.
- `libobs/obs-display.c`, `UI/window-basic-main.cpp` — preview blit, preview off, Studio Mode.
- `UI/multiview.cpp`, `UI/window-projector.cpp` — live multiview and projector costs.
- `libobs-d3d11/` — device, swapchain, state cache, NV12 textures, staging, keyed mutex.
- `plugins/win-capture/`, `libobs-winrt/` — game/monitor/window capture paths.
- `plugins/obs-nvenc/`, `plugins/obs-qsv11/`, `plugins/obs-ffmpeg/texture-amf.cpp` — encoder
  defaults and texture handoff.
- `plugins/obs-browser/` — CEF shared-texture paint.
- `shared/media-playback/media-playback/decode.c` — hardware decode readback.

Official documentation: <https://obsproject.com/docs/backend-design.html>,
<https://obsproject.com/kb/encoding-performance-troubleshooting>,
<https://obsproject.com/kb/gpu-selection-guide>,
<https://obsproject.com/kb/advanced-nvenc-options>,
<https://obsproject.com/kb/advanced-recording-settings-guide>,
<https://docs.nvidia.com/video-technologies/video-codec-sdk/13.1/nvenc-video-encoder-api-prog-guide/>.
