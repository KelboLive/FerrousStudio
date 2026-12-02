# Source and capture cost map (GPU/CPU, copies and read-backs)

**Date:** 2026-12-01  
**Branch:** `perf/gpu-budget` (based on `perf/obs-render`)  
**Machine:** Windows 11, Ryzen 9 7950X3D (16C/32T), NVIDIA RTX 4070 Ti SUPER, 2560x1440 HDR display  
**Build:** release (`cargo test --release`), desktop profile

This is the bottom-up companion to [PERFORMANCE-AUDIT.md](PERFORMANCE-AUDIT.md),
[OBS-RENDERING.md](OBS-RENDERING.md) and [STREAM-PATH.md](STREAM-PATH.md). It goes source by source:
what the producer does, what crosses to the compositor, how many times, and what it costs per frame
at 1080p, 1440p and 4K.

**Labels.** `M` = measured on this machine for this document (the micro-benchmarks in
`crates/ferrous-capture/tests/perf_source_cpu.rs`, `crates/ferrous-link/tests/jpeg_decode_bench.rs`,
`crates/ferrous-render/tests/perf_obs_after.rs`, `ferrous-output`'s `bench_scaled_nv12_vs_bgra`, or
the readback probe recorded in `docs/STREAM-PATH.md` 4.1). `E` = estimated from the code path, the
measured byte count and a measured bandwidth; the estimate's basis is named. Nothing here is a PIX
capture.

**Scope note.** A source's GPU *draw* cost is one textured quad inside the single composite pass and
is bandwidth-bound; at 1440p it is ≈0.05 ms for a full-canvas layer (E). The costs that matter in
this document are the copies, uploads and read-backs around the draw. The composite pass itself is
counted once in [STREAM-PATH.md](STREAM-PATH.md) and in the encoder audit, not repeated per source.

**At a glance.**

- GPU-resident paths are cheap and already close to OBS: WGC and Link hardware cost **one GPU copy**
  and no CPU pixels. The expensive sources are the ones that cross to the CPU every frame.
- Per painted frame the CPU pays, in ms at 1080p (1440p) [4K]: browser PNG **9.7 (17.2) [38.9]**,
  Link JPEG **7.9 (14.0) [31.6]**, nested multi-item compose **4.1–6.5 (7–12) [16–26]**, OBS plugin
  bridge **2.7 (4.5) [10.5]**, test-pattern regeneration **1.0 (1.7) [4.1]**.
- A full BGRA read-back costs **1.58 (2.33) [≈5.2]** ms; the engine now takes one only when a
  consumer truly needs pixels, and an NV12 read-back is roughly a third of that.
- The two compositors (program and vertical) each upload every CPU-backed source, so a live
  browser/webcam/media frame crosses PCIe twice per frame when both canvases show it.
- The biggest structural wins are all "stop crossing the CPU": browser shared surface, media/camera
  shared texture, GPU nested scenes, GPU transitions. Details in §9.

**Coverage.** §4 WGC (display/window/game, HDR, hidden/idle), including the absent DXGI duplication,
the absent game shared texture and cross-adapter; §5 browser/WebView2; §6 Media Foundation media and
webcam; §7.1 FFmpeg; §7.2 text/image/colour/test pattern; §7.3 nested scenes and clones; §7.4 Link
and OBS plugin sources; §8 activation, preview gating, capture rate and multiple consumers.

---

## 1. The common contract

Every source implements `Source` (`crates/ferrous-capture/src/lib.rs:82-104`) and offers two
pictures:

| Call | Returns | Used when |
|---|---|---|
| `latest_frame()` | `VideoFrame` with BGRA `data` | CPU compositor, a CPU-only filter, a nested scene (depth > 0), a Link "Source" push, a source that cannot be GPU-resident |
| `latest_gpu_frame()` | a `VideoFrame` that is `gpu` (shared texture) and/or `src_nv12` (NV12 planes) | the GPU compositor, top-level scene only |

`VideoFrame` (`crates/ferrous-core/src/frame.rs:7-29`) has three mutually exclusive pixel
representations:

- `data: Arc<Vec<u8>>` — tightly packed BGRA, 4 bytes/px.
- `src_nv12: Arc<Vec<u8>>` — NV12 planes, 1.5 bytes/px; the GPU compositor uploads and converts.
- `gpu: Arc<SharedFrame>` — a D3D11 texture shared by NT handle; the compositor opens it on its
  D3D12 device and samples it. Never visits the CPU.

The engine samples each visible item once per composition that draws it — program canvas, vertical
canvas, studio preview, a Link scene target, a multiview thumb (`collect_scene_layers`,
`crates/ferrous-engine/src/lib.rs:4534-4627`; `compose_vertical`, `4786-4870`). It asks for the GPU
picture only at the top level of a scene, only when the compositor can take it, and only when the
item's filters do not need pixels (`gpu_resident_ok`, `4737-4748`). Otherwise it asks for
`latest_frame()`.

The GPU compositor keeps one uploaded texture per distinct `Arc` identity
(`GpuCompositor::texture_for`, `crates/ferrous-render/src/gpu.rs:1666-1778`; NV12:
`texture_for_nv12`, `1786-1955`). A static image, text or colour is therefore uploaded once while it
is part of **every** composition drawn on that compositor; a live source is uploaded once per new
buffer. An auxiliary composition that omits it retires its texture (see §7.3), and it is uploaded
again next time it is drawn. **There are two `GpuCompositor`s** (program and vertical), each with its
own texture cache, so a CPU-backed source drawn on both canvases is uploaded twice per frame (see
§7.3 and waste item 7).

Per frame the engine decides, per canvas, what to read back
(`crates/ferrous-engine/src/lib.rs:2986-3112` for program, `3368-3440` for vertical):

- **NV12** only for consumers that take the GPU's NV12 (FFmpeg outputs, Hardware/JPEG Links).
- **BGRA** only when something on the CPU reads the picture (CPU encoder, the virtual camera on a
  due frame, a link that cannot take the canvas as-is, a transition, studio preview, CPU compositor).
- **Preview** is a preview-sized pass read back only when due and shown, or (on the window's device)
  never read back at all (`set_preview_width`, `gpu.rs:2593-2640`).
- Nothing at all when `main_idle` is true (`lib.rs:3154-3183`).

---

## 2. Per-source pipeline table

"Read-back" = GPU→CPU; "upload" = CPU→GPU. Byte counts are one frame at that resolution (BGRA
8.29 / 14.75 / 33.18 MB; NV12 3.11 / 5.53 / 12.44 MB at 1080p / 1440p / 4K). `pass` = full-frame
GPU pass attributable to the source, excluding the shared composite draw.

| Source | CPU copies | GPU copies / passes | Read-back | Upload | Active when | Refs |
|---|---|---|---|---|---|---|
| **WGC display**, GPU path | 0 (mutex clone) | 1 `CopyResource` into a 4-slot ring | none | none | while the source exists; every display frame, capped | `capture/wgc.rs:136-181`, `200-280`, `gpu_ring.rs:198-245` |
| **WGC display**, CPU path | 1 row copy from a mapped staging texture | 0 | 1 BGRA map | 1 BGRA (compositor upload) | GPU capture off/failed, or a CPU consumer asked in the last 2 s | `wgc.rs:244-279`, `56-118`, `106-109` |
| **WGC window / game**, GPU path | 0 | 1 `CopyResource` | none | none | while a window is followed; capture thread runs even when hidden if the source is kept | `wgc.rs:434-446`, `599-873` |
| **WGC window / game**, CPU path | 1 row copy | 0 | 1 BGRA map | 1 BGRA | only while polled (idles after 2 s unpolled) | `wgc.rs:106-118` |
| **WGC HDR** (any display in HDR) | as above | +1 tone-map pass; capture is Rgba16F (2× bytes) | as above (BGRA after the map) | as above | whenever `hdr_display()` is `Some` | `hdr.rs:26-96`, `132-300`, `wgc.rs:217-234`, `386-390` |
| **DXGI Desktop Duplication** | — | — | — | — | **not implemented**; WGC is the only desktop path | no `IDXGIOutputDuplication` in the tree |
| **Game capture shared texture** | — | — | — | — | **not implemented**; `GameCapture` is WGC on the game's window, not a graphics hook | `wgc.rs:605-873`; `capture/lib.rs:290-302` |
| **Browser (CDP screencast)** | PNG/WebP decode + RGB→BGRA write (or in-place RGBA swap); base64 decode on the source thread | 0 in Ferrous (Chromium composites in its own GPU process) | none | 1 BGRA | only while polled; screencast stops after 1 s unpolled | `browser.rs:98-138`, `576-698`, `704-724` |
| **MF media (in-process)** | GPU decode (DXVA) → staging copy + map → NV12 row copy, on the media thread | NV12→BGRA conversion pass (per drawn region) | 1 NV12 (only in the HW-decode path) | 1 NV12 (2 plane writes) | for the source's life; decoded frames above the canvas rate are dropped before the copy | `mfmedia.rs:288-411`, `413-539`, `297-298` |
| **MF media** on the CPU path | + NV12→BGRA convert (cached per picture) | — | — | — | when a CPU consumer asks | `mfmedia.rs:103-117` |
| **MF camera (in-process)** | 1 NV12 copy from the source-reader buffer (whole-plane when unpadded) | NV12→BGRA pass per drawn region | none | 1 NV12 | for the source's life; paced to the canvas rate before the copy | `mfcam.rs:272-336`, `389-451`, `338-387` |
| **FFmpeg media** | subprocess decodes + converts to BGRA; `read_exact` of a full BGRA frame into a pooled buffer | 0 | none | 1 BGRA | for the source's life (FFmpeg `-re` paces it) | `ffsource.rs:277-314`, `506-533` |
| **FFmpeg device** | same as FFmpeg media, `-r` caps at the canvas rate | 0 | none | 1 BGRA | for the source's life | `ffsource.rs:315-356` |
| **Text** | 0 per frame (same `Arc` until the file changes; then `render_text` on the render thread) | 0 | none | 1, once | visible | `text.rs:56-161`, `207-265` |
| **Image** | 0 per frame | 0 | none | 1, once | visible | `basic.rs:22-42` |
| **Colour** | 0 per frame | 0 | none | 1, once | visible | `basic.rs:8-20` |
| **Test pattern** | regenerates when the sweep crosses a pixel column; cached otherwise | 0 | none | 1 per regeneration | visible | `basic.rs:44-147` |
| **Nested scene** | CPU compose into BGRA (`Compositor`), full canvas for >1 item or a rotated parent; bounded for one unrotated item | 1 upload + parent draw | none | 1 BGRA per nested composition | visible, depth > 0 | `engine:4630-4654`, `render/lib.rs:840-917` |
| **Clone** | 0 (reads the original's frame) | shares the original's texture; one extra draw | none | none | visible | `engine:4751-4773` |
| **Link hardware, GPU frames** | 0 | MF decode → D3D11 VP BGRA blit → shared ring copy; compositor samples the ring | none | none | while the Link receives and the compositor wants GPU frames | `link/mfdec.rs:199-380`, `gpu_ring.rs:198-245` |
| **Link hardware, memory** | staging copy + map + NV12 row copy (or FFmpeg decode) | NV12→BGRA pass | 1 NV12 | 1 NV12 | when GPU frames are off | `link/receiver.rs:516-580`, `mfdec.rs:240-290` |
| **Link JPEG** | libjpeg-turbo decode to BGRA on a worker | 0 | none | 1 BGRA | per received frame | `link/receiver.rs:820-900`, `codec.rs` |
| **Link lossless** | delta/LZ4 decode to BGRA on a worker | 0 | none | 1 BGRA | per received frame | `link/receiver.rs:820-900` |
| **OBS plugin source** | host: render→texrender→stage→map→row copy→unpremultiply; TCP→`Vec`; then upload | 0 | **1 BGRA in the host** | 1 BGRA | while the host is alive (starts a separate process) | `capture/obs.rs:202-208`, `ferrous-obs/src/lib.rs:241-275`, `tools/obs-host/src/main.rs:212-300` |
| **Native plugin source** | fresh BGRA `Vec` allocated + zeroed, then the plugin renders into it, **per sample** | 0 | none | 1 BGRA per sample | visible | `ferrous-plugins/src/lib.rs:184-200` |

---

## 3. Cost per frame at each resolution

Costs are for **one source instance, sampled once, and drawn**. `CPU` is the sum of the producer
thread and the render-thread work the source causes (upload/readback/copy); `GPU` is the
source-specific copy/pass time, not the shared composite draw. `M`/`E` as defined above.

| Path | 1080p | 1440p | 4K | Basis |
|---|---:|---:|---:|---|
| WGC display/window/game, GPU | 0.01 / 0.02 | 0.01 / 0.03 | 0.01 / 0.07 | GPU copy E; CPU M (clone M) |
| WGC display, CPU path (incl. upload) | 1.7 + 0.6 / 0 | 2.6 + 1.1 / 0 | 6.4 + 2.5 / 0 | map+row copy M (row copy M; transfer ≈ docs 4.1), upload E |
| WGC HDR add-on | 0 / +0.03 | 0 / +0.05 | 0 / +0.11 | tone-map pass + 2× capture bytes, E |
| Browser, animated page | 10.3 / 0.05 | 18.3 / 0.1 | 41.4 / 0.2 | decode+convert M, upload E |
| Browser, transparent page swap add-on | +0.20 | +0.35 | +0.82 | M |
| MF media, HW decode → NV12 upload | 0.9 / 0.05 | 1.4 / 0.08 | 3.5 / 0.18 | NV12 readback E + row copy E + upload E |
| MF media, software decode | 0.3 / 0.05 | 0.5 / 0.08 | 1.5 / 0.18 | row copy + upload, E |
| MF camera, NV12 upload | 0.3 / 0.05 | 0.5 / 0.08 | 1.5 / 0.18 | copy + upload, E |
| FFmpeg media, in process | 1.0–1.4 / 0.05 | 1.8–2.5 / 0.08 | 4.1–5.7 / 0.18 | pipe read + upload, E (FFmpeg process CPU is separate) |
| Text / image / colour (steady state) | ≈0 / 0 | ≈0 / 0 | ≈0 / 0 | M (clone) |
| Test pattern, regeneration | 1.0 / 0.6 | 1.74 / 1.1 | 4.13 / 2.5 | regen M (1440p/4K) / E (1080p), upload E |
| Nested scene, multi-item | 4.1–6.5 + 0.6 / 0.05 | 7–12 + 1.1 / 0.1 | 16–26 + 2.5 / 0.2 | CPU compose M at 1080p, scaled E; upload E |
| Nested scene, single bounded item | 0.4–1.5 + 0.6 / 0.05 | 0.7–2.7 + 1.1 / 0.1 | 1.6–6 + 2.5 / 0.2 | M at 1080p, scaled E |
| Link hardware, GPU frames | 0.02 / 0.06 | 0.03 / 0.09 | 0.07 / 0.2 | VP blit + ring copy, E |
| Link hardware, memory | 0.85 / 0.05 | 1.3 / 0.08 | 3.0 / 0.18 | NV12 readback + upload, E |
| Link JPEG | 8.5 / 0.05 | 15.1 / 0.1 | 34.1 / 0.2 | decode M + upload E |
| Link lossless | 2–4 / 0.05 | 3–7 / 0.1 | 8–15 / 0.2 | LZ4/delta, E |
| OBS plugin source | 2.7 / 0.05 | 4.5 / 0.1 | 10.5 / 0.2 | host readback E/M + copies + upload |
| Native plugin source | 0.5–? / 0.6 | 1.0–? / 1.1 | 2.5–? / 2.5 | Vec alloc+zero E, plugin render unknown |

Add **one more upload per frame** for every CPU-backed source drawn on the second canvas (§7.3):
BGRA +0.6 / 1.1 / 2.5 ms; NV12 +0.25 / 0.4 / 1.0 ms and +1 conversion pass.

### 3.1 Measured micro-benchmarks (this machine)

Producer-side work, `perf_source_cpu` (`cargo test -p ferrous-capture --release --test
perf_source_cpu -- --ignored --nocapture --test-threads=1`):

| Probe | 720p | 1080p | 1440p | 4K |
|---|---:|---:|---:|---:|
| Browser PNG decode + RGB→BGRA (detailed page, 1.2/2.8/4.9/11.0 MB PNG) | 4.32 | 9.68 | 17.22 | 38.88 |
| Browser RGBA→BGRA in-place swap | 0.088 | 0.198 | 0.350 | 0.822 |
| `nv12_to_bgra` (CPU, rayon) | 0.240 | 0.515 | 0.884 | 1.950 |
| BGRA row copy out of a staging buffer (pitch = row at these widths) | 0.055 | 0.118 | 0.23–0.33 | 1.02–1.18 |
| Test pattern, full regeneration (cached path: `latest_frame`) | 0.000* | 0.000* | 1.735 | 4.131 |
| Test pattern, fresh source + first frame (bars built too) | 1.725 | 3.833 | 6.877 | 16.796 |
| Static BGRA frame clone | — | 0.000 | — | — |

`*` the 1080p sweep moves one pixel every ~2.1 ms, so back-to-back calls hit the same key; the
1440p/4K figures are what one engine frame pays when each canvas sample lands on a new key (up to
four regenerations per frame, see §7.2).

Other measured costs used in the table:

| Probe | Result | Source |
|---|---:|---|
| Link JPEG decode (turbojpeg, quality 90) 720p / 1080p / 1440p | 3.54 / 7.92 / 14.05 ms (4K ≈31.6 E) | `jpeg_decode_bench` |
| CPU BGRA→NV12 + scale, 1440p→1080p | 4.95 ms (was), 0.55 ms now with scaled GPU NV12 | `bench_scaled_nv12_vs_bgra` |
| BGRA read-back 1080p / 1440p | 1.58 / 2.33 ms (5.2–6.3 GB/s) | `docs/STREAM-PATH.md` 4.1 |
| 1440p 10-layer compose + BGRA read-back + `preview_rgba(360)` | 2.14 ms | `perf_obs_after::after_multiview_auxiliary_preview` |
| 1440p compose + 2 pooled NV12 conversions (1080p+720p) | 1.58 ms | `after_multi_geometry_nv12_pool` |
| Nested CPU compose @1080p: 4-item / 3-item transparent / 1-item bounded | 4.1–6.5 / 1.3–1.6 / 0.4–1.5 ms | `measure_nested_quality_and_speed` |
| Text re-render, 640 px wrap: 0 / 3 px outline | 0.51 / 6.29 ms | `perf_source_cpu` |

### 3.2 Cost constants behind the estimates

| Constant | 1080p | 1440p | 4K |
|---|---:|---:|---:|
| BGRA read-back (copy + map) | 1.58 M | 2.33 M | 5.2 E (area) |
| NV12 read-back | 0.6 E | 0.9 E | 2.0 E |
| BGRA upload (`write_texture`) | 0.6 E | 1.1 E | 2.5 E |
| NV12 upload (2 planes) | 0.25 E | 0.4 E | 1.0 E |
| GPU→GPU full BGRA `CopyResource` | 0.02 E | 0.03 E | 0.07 E |
| Full-frame GPU pass (fill) | 0.03 E | 0.05 E | 0.11 E |
| Full-frame CPU blend / conversion | 2.5 E | 4.9 M | 10 E |

Uploads are estimated at ≈12–14 GB/s effective PCIe; VRAM copies at ≈400 GB/s; passes at ≈300 GB/s
fill. These are order-of-magnitude and labelled E on purpose.

---

## 4. WGC display / window / game capture

**Producer.** `windows_capture` delivers a frame per display refresh on its own thread
(`on_frame_arrived`). Ferrous does not use a custom `MinimumUpdateIntervalSettings` because it
quantises to refresh boundaries; instead the cap is enforced first thing in the callback
(`accept_frame`, `wgc.rs:326-350`), so a dropped frame pays **no** tone map and **no** copy.

**GPU path** (`publish_gpu`, `wgc.rs:136-181`): the captured texture is `CopyResource`d into the
next free slot of a 4-texture ring (`gpu_ring.rs:19-21`, `198-245`). Each slot is shared by NT handle
(`CreateSharedHandle`, read/write access) and the ring has a shared D3D11 fence; after the copy the
capture signals the fence and flushes, and the compositor's D3D12 queue waits on it
(`gpu.rs:1603-1647`). No CPU wait, no CPU pixels. The compositor opens each ring slot once
(`open_shared`, `gpu.rs:1545-1601`) and keeps it for 240 frames.

- **Passes:** one copy, no shader pass. Sample is drawn by the composite pass.
- **VRAM:** 4 × BGRA (33 / 59 / 133 MB at 1080p / 1440p / 4K), plus, on an HDR desktop, the 16F
  capture texture and the BGRA tone-map target while the capture lives.
- **Resize:** a live window resize would rebuild the ring per frame and pin four textures, so a
  changed size is held until it repeats or 500 ms pass (`RESIZE_SETTLE`, `resize_confirmed`,
  `wgc.rs:80-94`). The picture can freeze for up to 500 ms during a churn, never longer.
- **No shared fence** (older driver/OS): the capture waits for the copy with an event query and
  spins/sleeps up to 100 ms (`gpu_ring.rs:247-283`). This keeps the same picture but serialises the
  producer; worth measuring on old systems.

**CPU path** (`wgc.rs:244-279`). `cpu_needed()` (`wgc.rs:96-118`) is the gate:

- GPU capture off: display capture always copies (its ordinary path); window/game capture copies
  only while polled in the last 2 s (`idle_cpu`).
- GPU capture on: copies only while `cpu_wanted_recently()` — i.e. some consumer asked
  `latest_frame()` in the last 2 s. That is a CPU compositor, a CPU-only filter, a nested scene at
  depth > 0, a Link "Source" push, or the engine's fallback after `accepts_gpu_frame` refused.

The copy is one row-by-row pass from the mapped staging texture into a recycled pooled buffer
(`FramePool::take_uninit`), no scratch copy, no fresh 8 MB allocation per frame
(`frame.rs:188-266`). Measured here: 0.12 / 0.29 / 1.18 ms of row copy, plus the map transfer
(≈1.6 / 2.3 / 5.2 ms by the read-back probe).

**Waste that already exists:** if GPU capture is on *and* a CPU consumer wants frames, the source
pays **both** the ring copy and the CPU read-back, although the engine will never draw the ring
frame. This happens for any item with a plugin filter or background removal (`gpu_resident_ok`
false) and for any nested/scene-push use. See waste item 8.

**Hidden / idle.**

- The source itself is kept only if the item is visible on some drawn canvas, has audio, is a
  scene/clone, or has `keep_running` (`sync_sources`, `lib.rs:4923-4946`). Otherwise it is dropped
  after `IDLE_GRACE` = 10 s (`lib.rs:348`), and its audio channel with it.
- Between hide and the grace period, capture keeps running: a display capture still copies every
  frame (GPU or CPU), a window/game capture idles only its CPU copy.
- A `keep_running` display capture that is hidden still captures and ring-copies forever. A
  `keep_running` window/game source still captures (GPU copy) but idles its CPU copy.

**HDR.** `hdr_display()` (`hdr.rs:26-96`) returns the first active HDR display on the machine. If it
returns `Some`, **every** WGC source asks for `ColorFormat::Rgba16F` and tone-maps, including a
window that lives on an SDR monitor (`wgc.rs:386-390`, `217-234`). Cost: 2× the capture bytes, one
full-frame tone-map pass on the capture device, and the BGRA intermediate. The CPU read-back after
the map is unchanged (BGRA). On a mixed HDR/SDR desktop this is pure waste for the SDR sources; see
the "also worth doing" list in §9.

**No Desktop Duplication, no game hook.** There is no `IDXGIOutputDuplication` anywhere in the tree
and no in-process graphics hook: `GameCapture` is a `WgcSource` on the detected game window
(`wgc.rs:605-873`). Compared with OBS this means:

- no zero-copy game shared texture (OBS opens the game's own texture), so a game always pays one
  WGC/DWM copy;
- no DXGI duplication fallback for systems where WGC is unavailable (pre-1903 or blocked);
- no injection into the game, which is a deliberate anti-cheat/robustness trade-off, not a bug.

**Cross-adapter.** The ring is created on the capture frame's device and records its LUID. The
compositor compares its own LUID before opening (`gpu.rs:1545-1560`). A mismatch returns `None`,
which sets `shared_ok = false` **for the compositor**, and after ≤500 ms the engine clears the
**global** `set_gpu_capture(false)` (`lib.rs:3845-3849`). So one source on another GPU downgrades
every WGC source in the session to the CPU path. The NV12 sources are unaffected (they upload bytes,
which crosses adapters fine). See waste item 9.

---

## 5. Browser / WebView2

Ferrous does **not** embed WebView2 or use an accelerated browser surface. It launches a headless
Edge/Chrome (`--headless=new`) shared by all browser sources and drives it over CDP
(`browser.rs:140-306`). Frames come from `Page.startScreencast` as **PNG** by default (lossless
WebP opt-in, with automatic fallback on decode failure), base64 over the websocket.

Per painted frame:

1. base64 decode on the source thread (`browser.rs:677-679`);
2. `image::load_from_memory` → `DynamicImage` (PNG inflate + unfilter + colour expansion);
3. RGB→BGRA write (one pass, no intermediate RGBA) or in-place RGBA→BGRA swap
   (`decode_frame`/`rgba_to_bgra`, `browser.rs:98-138`);
4. publish the `VideoFrame`; the compositor uploads it (BGRA) and draws it.

Measured on this machine, detailed page: **9.68 ms at 1080p, 17.22 ms at 1440p, 38.88 ms at 4K**
per painted frame (decode + channel conversion), plus 0.6/1.1/2.5 ms upload (E). At 60 repaints/s
that is ~0.6 / 1.0 / 2.3 cores just for the browser, before Chromium's own raster/GPU process. A
quieter page costs less because the screencast only sends frames when the page paints.

**Rate and size.** `fps` is clamped to the canvas rate at creation (`capture/lib.rs:134-150`), and
`everyNthFrame = max(1, 60 / fps)` (`browser.rs:576-581`); `maxWidth/maxHeight` are the source size
(clamped to 3840x2160). The canvas rate is not re-read if it changes later; a settings change
recreates the source. PNG quality is forced to 100 (`browser.rs:592`).

**Hidden / idle.** If nobody polls for 1 s the source sends `Page.stopScreencast` and, while frames
still arrive, acknowledges and **drops them without decoding** (`browser.rs:604-617`, `667-675`).
Polling again restarts the screencast and takes one screenshot immediately so a static page does not
stay blank (`619-634`). A page that has not painted for 3 s also gets a screenshot
(`QUIET`, `645-652`).

Hiding a browser source releases nothing immediately: the target/window is closed only when the
source is dropped after the 10 s idle grace (`Target.closeTarget`, `browser.rs:699-701`), and the
shared browser (and its GPU process) ends only with its **last** source (`SharedBrowser::drop`,
`297-306`). Hiding one browser source while another stays visible therefore keeps all of Chromium
resident; hiding the last one frees the browser after the grace period.

**Shared browser.** One browser per process for all sources, one window per source, job-object
cleanup and orphan sweep (`browser.rs:151-306`, `379-503`). That is the same topology as OBS (one
CEF, many browser sources), but Chromium still has to composite and encode a frame per source.

**Browser GPU process.** All of Chromium's raster, compositing and PNG encoding happen in its own
helper processes (renderer, GPU, network), outside Ferrous. They cost real GPU/CPU time — visible
under `msedge.exe` in Task Manager or `nvidia-smi` — but Ferrous's per-source accounting cannot see
them: `BrowserSource::pids()` returns only the launcher pid (`browser.rs:721-723`). The only part of
the browser path Ferrous owns is base64 + image decode + the upload. This is the opposite of OBS's
CEF integration, where the browser composites into a texture OBS can sample directly.

**Compared with OBS.** OBS uses CEF with accelerated paint: the browser hands OBS an NT shared
texture, which OBS samples — 0 CPU copies, 0 GPU copies, no encode/decode of the frame. Ferrous's
CDP screencast is the dominant source-path cost in the product. See waste item 1.

---

## 6. Media Foundation media and webcam

**Media** (`mfmedia.rs`). `SourceConfig::Media` is played in-process by Media Foundation when
Windows can open it, with `FERROUS_FFMPEG_MEDIA` as an escape hatch (`capture/lib.rs:178-214`).
With `hw_decode` the source reader gets an `IMFDXGIDeviceManager` and the decoder runs DXVA; the
reader output is forced to NV12.

Per decoded frame on the media thread (`Player::picture`, `mfmedia.rs:413-539`):

- hardware picture (`IMFDXGIBuffer`): `CopySubresourceRegion` into a persistent **staging** texture,
  `Map`, then copy each luma/chroma row into a recycled `Vec` (`446-490`);
- software picture: copy the contiguous buffer rows (`492-538`).

The frame is then published as `VideoFrame::from_nv12` and uploaded by the GPU compositor as two
planes, converted to BGRA by a shader pass (`gpu.rs:1786-1955`). So a hardware-decoded media frame
makes the round trip **GPU decode → GPU→CPU staging copy + map → CPU NV12 → CPU→GPU upload → GPU
NV12→BGRA pass**. Measured/estimated cost: ≈0.9 / 1.4 / 3.5 ms CPU per frame (E from the NV12
read-back and upload constants) and ~2× the NV12 bytes over PCIe per frame (~6.2 MB at 1080p,
11 MB at 1440p, 25 MB at 4K).

Rate: decoded frames above the canvas rate are dropped **before** the staging copy
(`FramePacer::due`, `mfmedia.rs:391-393`), which is the cheapest place to drop them.

The CPU fallback is not free: a consumer that needs BGRA (CPU compositor, CPU filter, nested scene)
gets `to_bgra` once per picture, cached by the NV12 `Arc` (`mfmedia.rs:103-117`), measured 0.52 /
0.88 / 1.95 ms.

**Camera** (`mfcam.rs`). The source reader converts the device's native format (YUY2, MJPG, …) to
NV12; for Motion JPEG the driver's video engine may do the decode. The frame is copied out of the
reader buffer into a recycled `Vec` (whole-plane single copy when the pitch equals the width,
`mfcam.rs:409-411`), published as NV12, uploaded and converted on the GPU. Cost ≈0.3 / 0.5 / 1.5 ms
CPU per frame. Pacing happens before the copy (`317-323`).

**Where a shared texture removes the round trip.** The Link hardware decoder already does exactly
the right thing in `ferrous-link/src/mfdec.rs`: decode → `ID3D11VideoProcessor` NV12→BGRA on the
decoder's device → `publish_shared` into a `gpu_ring` (shared NT handles + fence) → compositor
samples it, never visiting memory (`mfdec.rs:199-380`). Media Foundation media/camera can
reuse that exact pattern:

- media: the decoded `ID3D11Texture2D` is already there; skip the staging read-back and upload,
  convert with the video processor into a ring, share. Removes the staging copy, the map, the CPU
  row copy and the upload; leaves one VP blit + one ring copy on the GPU.
- camera: only when the source reader can deliver `IMFDXGIBuffer` (needs a D3D manager and a device
  that supports it); fall back to the current path otherwise.

Sharing the decoded **NV12** texture itself would also skip the VP blit, but `gpu_ring::Ring` is
fixed to `DXGI_FORMAT_B8G8R8A8_UNORM` (`gpu_ring.rs:132-147`) and `SharedFrame` has no format field
(`frame.rs:33-46`), so that is the larger change. Sharing BGRA through the existing VP+ring is the
smaller one and already has a working reference in the Link decoder.

This is the single change that would make Ferrous strictly better than OBS on media decode, because
OBS 31 always transfers hardware frames back to RAM (`av_hwframe_transfer_data` + async copy +
upload); Ferrous would keep them on the GPU. See waste item 3.

---

## 7. FFmpeg, static sources, nesting, Link, OBS plugins

### 7.1 FFmpeg media source

FFmpeg runs as a subprocess and writes **BGRA** rawvideo to stdout (`ffsource.rs:422-442`). The video
thread allocates from a `FramePool` and `read_exact`s a full 8.29 / 14.75 / 33.18 MB frame per frame
(`ffsource.rs:519-530`), which the compositor uploads. There is no NV12 view: the CPU copies 4
bytes/px across the pipe and PCIe buys nothing.

The rate is handled at the input: `-re` for native-speed playback, `-r <canvas>` only when the file
is faster than the canvas (`ffsource.rs:309-313`), and `-r` on a device only when the canvas is
slower (`350-355`). Looping uses a 5000-entry concat list to avoid the decoder flush hitch
(`202-211`). Audio goes over a loopback TCP socket as f32le (`427-441`).

Cost: pipe read + upload ≈1.0–1.4 / 1.8–2.5 / 4.1–5.7 ms of CPU in this process (E), plus a whole
FFmpeg process. On the CPU path (RendererMode::Cpu) the same BGRA frame feeds the CPU compositor with
no upload.

### 7.2 Text, image, colour, test pattern

- **Colour** and **image**: built once; every `latest_frame` is an `Arc` clone, and the compositor
  uploads by buffer address, so one upload per session per compositor (`basic.rs:8-42`,
  `gpu.rs:1666-1778`). Measured clone: 0.000 ms.
- **Text**: rasterised by `fontdue` only when the text (or the watched file) changed
  (`text.rs:207-218`). The watcher polls the file every 1 s off the render thread and publishes a new
  `Arc<str>` only on change (`220-265`), so the common case is an `Arc` clone. On change,
  `render_text` runs **on the render thread** (it is called from `latest_frame`). Measured 0.51 ms
  without outline and **6.29 ms** with a 3 px outline at 640 px wrap, because the outline is an
  O(pixels × r²) max filter (`text.rs:100-125`). A 4K-sized text frame or a large outline is
  proportionally worse.
- **Test pattern**: cached by `PatternKey { width, height, sweep position }`
  (`basic.rs:68-128`). The sweep moves one pixel per ~1.6 ms at 1440p and ~1.1 ms at 4K, while one
  engine frame samples the source up to four times (program, vertical, multiview, studio/Link). So
  consecutive samples can each land on a new key and each pay a full regeneration + upload:
  measured 1.74 ms (1440p) / 4.13 ms (4K) per regeneration, plus 1.1 / 2.5 ms upload. The existing
  ignored test `test_pattern_reuses_one_frame_per_sample_group` documents this.

### 7.3 Nested scenes, clones, two canvases

**Nested scenes** are composed by a private **CPU** `Compositor` into BGRA and then uploaded as a
layer (`compose_nested` → `compose_transparent_at`, `render/lib.rs:840-917`; engine `4630-4654`).
Measured at a 1080p canvas: 4.1–6.5 ms for a 4-item scene, 1.3–1.6 ms for 3 transparent overlays,
0.4–1.5 ms for one bounded unrotated item (the bounded path composes only the visible area; a
pass-through full-canvas single item costs nothing). At 1440p/4K scale by area: ≈7–12 / 16–26 ms for
multi-item (E). This is per nested composition **while its content changes**: a static nested scene
hits the memo (`memo.get(true, size, layers)`, `render/lib.rs:855`) and costs nothing, and its
upload is cached by `Arc` identity. A live nested scene (a webcam or game inside a scene item)
therefore costs more than the source it contains in many setups.

**Clones** read the original's frame (`item_frame_with` maps a clone to its original,
`engine:4751-4773`) and are drawn again; there is no second capture, no second decode, no second
upload. Correct and cheap.

**Two canvases.** Program and vertical are two separate `Renderer`s and therefore two
`GpuCompositor`s, each with its own upload cache and its own shared-texture map. A CPU-backed source
visible on both canvases is **uploaded twice per frame** (BGRA: 2 × 8.3/14.7/33 MB; NV12: 2 × 3.1/5.5/12.4
MB plus two conversion passes). For NV12 the upload can also be duplicated *within* one compositor
when the two layers show different regions of the same picture: `nv12_region` returns a sub-rectangle
only when it saves ≥20 % (`gpu.rs:798-846`), e.g. a 16:9 camera cropped into a 9:16 vertical layout,
so program and vertical each upload their own region. When GPU preview is on the two compositors
share one D3D12 device (`share_window_device`, `gpu.rs:3782-3791`, `app/src/app.rs:8636-8669`), so a
shared texture cache is feasible; with GPU preview off they are separate devices.

**Auxiliary compositions churn the cache.** `prepare` keeps only the textures used by the composition
it is preparing and moves every other cached texture to the spare list (`gpu.rs:2163-2187`). Program,
studio preview, Link scenes and multiview all use the **same** program compositor, so a source that
appears only in, say, the program scene is retired by the studio-preview composition drawn after it,
and is uploaded again on the next program frame. With a static overlay in a live scene that can mean
a full re-upload of the overlay every frame (0.6 / 1.1 / 2.5 ms at 1080p / 1440p / 4K) for as long as
the auxiliary composition runs. Evicting by frame count instead (as `layer_binds` already does) would
fix it.

### 7.4 Link receiver (NV12 / JPEG / lossless) and OBS plugin sources

**Link.** The receiver decodes into a timeline and hands out the newest due frame; repeated calls in
one engine frame return the same `Arc` (`receiver.rs:55-106`, `220-257`). Three codecs:

- **Hardware** (in-process MF decoder): if `ferrous_link::set_gpu_frames` holds the compositor's
  LUID, the decoder creates its device on that adapter, converts NV12→BGRA with the D3D11 video
  processor and publishes through a shared ring (`mfdec.rs:199-290`). 0 CPU; one GPU blit + one copy.
  Without it, the decoder staging-reads NV12 to memory (`mfdec.rs:240-290`), uploads it and converts
  on the compositor. FFmpeg is the last-resort decoder (`receiver.rs:516-580`).
- **JPEG**: libjpeg-turbo decode to BGRA on a worker pool (up to 8 threads, `receiver.rs:822-829`).
  Measured 7.92 ms at 1080p, 14.05 ms at 1440p per decoded frame (3.54 at 720p); 4K ≈31.6 E.
- **Lossless**: delta + LZ4 on a worker; estimate 2–7 ms at 1080p–1440p.

**A CPU consumer downgrades every Link.** If any consumer calls `latest_frame()` on a GPU-resident
Link frame, the receiver logs a warning, calls `set_gpu_frames(None)` **globally** and drops that
tick (`receiver.rs:222-233`). From then on every Link decodes to memory and uploads, even on the
program. Triggers: a Link source with a CPU-only filter, a Link source inside a nested scene
(depth > 0), a Link "Source" push (`engine:3662-3676`), or the CPU compositor. See waste item 6.

**OBS plugin sources.** A separate `ferrous-obs-host` process loads the real libobs. Per frame it
renders the source into a transparent texrender (to keep alpha), `gs_stage_texture`s it, maps the
stage surface, copies every row into a `Vec`, un-premultiplies on the CPU, sends it over TCP, reads
it into another `Vec`, and the compositor uploads it (`tools/obs-host/src/main.rs:212-300`,
`ferrous-obs/src/lib.rs:241-275`). That is 1 GPU read-back + 2 CPU copies + socket + 1 upload per
frame: ≈2.7 / 4.5 / 10.5 ms CPU (E/M) on top of the host process's own render. There is no libobs
API for a GPU texture hand-off, so removing this needs a different bridge design.

**Native plugin sources.** `render_source` allocates and zeroes a fresh `w*h*4` buffer and renders
into it **on every call** (`ferrous-plugins/src/lib.rs:184-200`). The engine calls it once per canvas
per frame, so a 1080p plugin source drawn on program + vertical allocates/zeroes 16.6 MB and renders
twice per frame, and uploads twice. There is no per-frame cache like the test pattern's.

---

## 8. Activation: paused, hidden, preview, rate, consumers

**Which sources run.** `shown_items_for` (`engine:407-480`) walks:

- the program scene, counting an item if `main` is drawn and `item.visible`, or `vertical` is drawn
  and the vertical layout places it visible, or the item can bring audio;
- the studio preview scene, the outgoing scene of an active transition, Link scene targets and Link
  source targets; nested scenes recursively; clones pull in their original.

`sync_sources` (`engine:4880-5053`) keeps exactly those (plus `keep_running` and scene/clone items)
alive; anything else sleeps after 10 s and is destroyed, releasing its audio channel. A scene/clone
item is composed by the engine and has no source of its own. There is no separate "paused" state:
the closest is `keep_running` on a hidden item, which keeps the source alive but (for window/game
capture) idles its CPU copy; a display capture or media/FFmpeg source so kept keeps working at full
rate even though nothing draws it.

**Which canvases run.** `canvas_use` records what the last frame actually drew
(`CanvasUse`, `engine:371-391`, `3523-3529`). `main_idle` (`3154-3183`) skips the whole program
composition when no preview is due and no output, Link, vcam, studio preview, transition, encoder or
extra output needs it. The vertical canvas is composed only when an output/transition needs it or its
preview is due (`vertical_needed`, `2359-2366`, `3412`). A memo hit skips drawing an unchanged scene
(`render/lib.rs:671-727`).

**Previews.** `preview_is_due` = every `fps.div_ceil(max_fps)`-th rendered frame
(`preview_divisor`, `2333-2344`); `pcfg.main` / `pcfg.vertical` gate which canvas; the GPU preview is
drawn at `pcfg.width` / `pcfg.vertical_width` and only read back when due (or one frame early when
the pipelined read-back needs it, `canvas_preview_soon`, `2346-2350`). On the window's device the
preview is a texture the window samples — no read-back at all (`set_preview_width(None)` after
publishing, `window_preview`, `gpu.rs:2593-2640`).

**Capture rate vs canvas rate.**

| Source | Cap mechanism | Drops before |
|---|---|---|
| WGC display/window/game | fixed `frame_gap = 1/min(canvas_fps, max_fps)`; `accept_frame` absorbs refresh quantisation | tone map, ring copy, read-back |
| Browser | `everyNthFrame = max(1, 60/fps)`, fps = min(canvas, source) at creation | screencast capture/encode (Chromium side) |
| MF media | `FramePacer` at canvas fps | staging read-back |
| MF camera | `FramePacer` at canvas fps | NV12 copy |
| FFmpeg media | `-r` only when the file exceeds the canvas rate | decoder/pipe |
| FFmpeg device | `-r` only when the canvas is below the device rate | decoder/pipe |
| Link | sender cadence; receiver timeline takes the newest due frame | already decoded |

**Multiple consumers.** Every composition that draws an item samples it: program, vertical, studio
preview, a Link scene target, a multiview thumb, a source projector. For GPU-resident WGC that is a
mutex clone; for Browser/FFmpeg an `Arc` clone; for MF camera/media `latest_gpu_frame` is a cheap
clone and `to_bgra` is cached per picture. The costs that multiply are the **uploads and conversion
passes**, once per compositor (and once per distinct NV12 region) — not the decode, which happens
once on the source thread. The exceptions are native plugin sources and the test pattern, which
regenerate per call (§7.2, §7.4).

---

## 9. Top 10 source-path waste items

Impact is per frame at 60 fps unless stated. Figures are 1080p, with (1440p) and [4K] where useful.
Effort: S/M/L. Risk: low/medium/high (of a visible regression or quality change).

| # | Item | Expected saving | Effort | Risk | Refs |
|---|---|---|---|---|---|
| 1 | **Browser frames are PNG-decoded on the CPU.** CDP screencast → inflate → BGRA → upload. | 9.7 (17.2) [38.9] ms CPU per painted frame + 0.6 (1.1) [2.5] ms upload. At 60 repaints/s: 0.6 (1.0) [2.3] cores and 0.5 (0.9) [2.0] GB/s of PCIe. A GPU shared surface removes nearly all of it. | L | medium | `browser.rs:98-138`, `576-698` |
| 2 | **Live nested scenes are CPU-composed and re-uploaded every frame.** A static one hits the memo. | 4.1–6.5 (7–12) [16–26] ms CPU + one 8.3 (14.7) [33.2] MB upload per changed nested composition per frame. GPU texrender: ~0.1 ms. | L | high | `render/lib.rs:840-917`, `engine:4630-4654` |
| 3 | **MF media hardware decode round-trips through RAM.** Staging copy + map + row copy, then upload again. | ≈0.9 (1.4) [3.5] ms CPU + ~2× NV12 PCIe (6.2 / 11 / 25 MB per frame). Reuse the Link's VP+shared-ring path (`mfdec.rs:199-290`) to make it 1 VP blit + 1 ring copy. This is also the change that beats OBS on media decode. | M–L | medium | `mfmedia.rs:413-539` |
| 4 | **Link JPEG is decoded on the CPU at full resolution.** | 7.9 (14.0) [31.6] ms per decoded frame. DCT-scaled decode (1/2 or 1/4) when the item is drawn smaller cuts 3–4×; otherwise prefer Hardware Link. | M | medium | `receiver.rs:820-900` |
| 5 | **OBS plugin sources pay a full read-back + TCP + re-upload.** | ≈2.7 (4.5) [10.5] ms CPU per frame plus the host's own GPU read-back; 8.3 (14.7) [33.2] MB each way. Needs a different bridge (shared texture from the host) to remove. | L | high | `tools/obs-host/src/main.rs:212-300` |
| 6 | **One CPU consumer silently downgrades every GPU Link.** | After the first `latest_frame()` on a GPU Link frame, all Links read back + upload NV12 forever: ≈0.85 (1.3) [3.0] ms + 3.1 (5.5) [12.4] MB upload per Link per frame. Fix: decide per source, or hand back the last CPU copy without a global switch. | S–M | low | `receiver.rs:222-233`, `engine:3662-3676` |
| 7 | **CPU-backed sources are uploaded once per compositor.** Program + vertical = two uploads per frame; NV12 may be two regions. | One upload per extra canvas: 0.6 (1.1) [2.5] ms and 8.3 (14.7) [33.2] MB per BGRA source, or 0.25 (0.4) [1.0] ms + 3.1 (5.5) [12.4] MB and one conversion pass per NV12 source. Share uploaded textures across the two compositors when they share a device. | M | low | `gpu.rs:1666-1955`, `engine:4786-4870` |
| 8 | **A source with a CPU-only filter pays both the GPU ring and the CPU read-back.** | One wasted full-frame GPU copy + 8.3 (14.7) [33.2] MB of ring VRAM per such source; the ring copy runs every frame while only the CPU frame is drawn. Decide once per source whether to publish to the ring. | S–M | low | `wgc.rs:235-246`, `gpu_resident_ok`, `engine:4737-4748` |
| 9 | **Cross-adapter capture disables GPU capture for the whole session.** | Every WGC source falls back to ≈1.7 (2.6) [6.4] ms of CPU read-back + 0.6 (1.1) [2.5] ms upload per frame. A per-source/per-adapter decision keeps same-adapter sources on the GPU. | M | low | `gpu.rs:1545-1560`, `engine:3843-3852` |
| 10 | **Test pattern regenerates and re-uploads up to four times per engine frame.** | Up to 4 × 1.7 (1440p) / 4.1 (4K) ms CPU and 4 uploads (1.1 / 2.5 ms) per engine frame. Generate once per engine frame (or advance the sweep per generated frame). | S | low | `basic.rs:68-147`, `perf_obs_capture.rs` |

**Also worth doing, below the top 10**

- **Virtual camera** converts 1440p BGRA→1080p NV12 on the CPU for every due frame (4.95 ms
  measured) after an 8.3/14.7 MB BGRA read-back. Ask the GPU for NV12 at 1920x1080 instead: ~0.6 ms
  read-back, no CPU conversion. `engine:3597-3610`, `STREAM-PATH.md` §5 item 2.
- **Transitions** force a BGRA read-back and a CPU full-frame blend, then recompose for GPU encoders.
  A GPU two-texture pass removes ~2.3 ms read-back + ~2–6 ms blend/upload per transition frame.
  `engine:3214-3319`, `transitions.rs`.
- **HDR is decided per machine, not per monitor.** An SDR window on a mixed desktop captures 16F and
  tone-maps: 2× capture bytes + one full-frame pass. `hdr.rs:26-96`, `wgc.rs:386-390`.
- **Text re-render with outline**: 6.3 ms on the render thread per change at 640 px, 3 px outline;
  make the dilate separable or render off-thread. `text.rs:100-161`.
- **Native plugin sources** allocate + zero and render per sample; cache per engine frame.
  `ferrous-plugins/src/lib.rs:184-200`.
- **Auxiliary compositions evict the program compositor's texture cache** (studio preview, Link
  scenes, multiview; §7.3). A static overlay unique to the program scene can be re-uploaded every
  frame while an auxiliary composition runs: 0.6 / 1.1 / 2.5 ms at 1080p / 1440p / 4K. Keep entries
  for one frame or evict by LRU. `gpu.rs:2163-2187`.
- **4K frame-pool headroom**: `POOL_BYTES` is 64 MB (`frame.rs:186`), which holds only two 4K BGRA
  buffers, so with three frames in flight the capture allocates a fresh 33 MB buffer (page faults)
  per frame. Scale the cap with the frame size or raise it for 4K.
- **FFmpeg media pipes BGRA.** NV12 over the pipe (1.5 B/px) plus a GPU conversion would cut the
  pipe and upload traffic by 62 %; it does not beat in-process MF for local files, but it would help
  remote/odd codecs and the device path. `ffsource.rs:422-442`.

---

## 10. OBS vs Ferrous, source by source

| Source | OBS | Ferrous | Verdict |
|---|---|---|---|
| Monitor capture | DXGI duplication → 1 `CopyResource`; WGC → 1 copy | WGC → 1 ring copy, optional CPU read-back | tie on the GPU path; Ferrous has no DXGI fallback |
| Window capture | WGC, 1 copy | WGC, 1 ring copy, CPU read-back gated and idles | tie; Ferrous idles better |
| Game capture | Graphics hook → the game's own shared texture; 0 CPU, 1 copy in the game | WGC on the game window; 1 DWM/WGC copy, no hook | **OBS better** (and no anti-cheat risk for Ferrous) |
| Browser | CEF accelerated paint → shared texture; 0 CPU | headless Chromium CDP screencast → PNG decode on CPU | **OBS much better** |
| Media, HW decode | GPU decode → `av_hwframe_transfer_data` to RAM → async copy → upload (2 CPU copies) | MF GPU decode → staging NV12 → upload (1 CPU copy, 1.5 B/px) | **Ferrous better**, and one shared-texture step away from much better |
| Webcam / capture card | async BGRA: 2 CPU copies + upload | MF NV12: 1 CPU copy + upload (1.5 B/px) | **Ferrous better** |
| Image / text / colour | upload once, occasional texrender for crop | upload once; crop handled in the same draw | Ferrous slightly better |
| Nested scene | GPU texrender sampled by the parent | CPU compose + upload | **OBS better** |
| Transitions | shader passes | CPU blend (+ read-back and recompose) | **OBS better** |
| Filters | last-filter bypass; disabled filters draw nothing | one pass per enabled filter, no bypass | OBS slightly better |
| OBS plugin source | in the same renderer, no boundary | out-of-process libobs, read-back + TCP + upload | **OBS better** |
| Link | not built in (obs-teleport is a plugin, CPU) | in-process hardware decode + shared ring; JPEG/lossless CPU | **Ferrous better** |
| Multiview / projector | live-renders every scene/cell every frame | gated to ~10/30 fps, GPU preview pass at thumbnail size | **Ferrous better** |
| Idle / hidden | never idles; browsers and multiview keep everything alive | memo, `main_idle`, 10 s idle grace, browser screencast stop | **Ferrous better** |
| 4K capture | full-resolution copy, always | full-resolution copy but capped before the copy, CPU read-back idle | Ferrous slightly better |

### Where Ferrous can beat OBS, especially on media

1. **Media/camera shared texture (the big one).** OBS has no GPU-resident decoded-media path at all.
   Ferrous already has every piece: `VideoFrame::gpu`, the shared ring with a fence, and a working
   NV12→BGRA video-processor blit in the Link decoder (`mfdec.rs:199-290`). Wiring the Media
   Foundation media source to that path makes local 4K60 playback cost one VP blit + one ring copy
   per frame on the GPU and **zero CPU copies**, while OBS moves 1.5–4 B/px to RAM and back. This is
   the clearest architectural win available, and it also covers capture cards and (where the device
   allows D3D buffers) webcams.
2. **NV12 is the native hand-off for everything else.** Cameras, capture cards, Link and media all
   arrive as NV12; the compositor converts once, in the draw region, and encoders can take the same
   planes. OBS's async path is BGRA-first and converts on upload.
3. **Idle and gating.** Already better; keep it while adding texture paths (do not adopt OBS's
   always-render loop to get shared textures).
4. **Per-geometry NV12 pool.** With the pool, two outputs at 1080p share one conversion; OBS also
   shares one conversion, so this is parity, not a win — but it removes the per-encoder copy+convert
   that still exists for in-process NVENC (`STREAM-PATH.md` §5 item 1).
5. **Capture read-back gating.** OBS's WGC path avoids the CPU read-back unconditionally; Ferrous
   does too when GPU capture is on, and can idle the read-back when only the GPU needs the picture.
   The weakness is the global fallbacks (items 8 and 9 above): those are the places where Ferrous is
   currently *worse* than its own design.

---

## 11. How the numbers were obtained

```text
# Producer-side CPU probes (new, ignored):
cargo test -p ferrous-capture --release --test perf_source_cpu -- --ignored --nocapture --test-threads=1

# Link JPEG decode:
cargo test -p ferrous-link --release --test jpeg_decode_bench -- --ignored --nocapture

# 1440p compose/read-back/NV12/scaled-NV12:
cargo test -p ferrous-render --release --test perf_obs_after -- --ignored --nocapture --test-threads=1
cargo test -p ferrous-output --release --lib bench_scaled_nv12_vs_bgra -- --ignored --nocapture

# Nested-scene CPU compose:
cargo test -p ferrous-render --release --lib measure_nested_quality_and_speed -- --ignored --nocapture

# Existing test-pattern probe:
cargo test -p ferrous-capture --release --test perf_obs_capture -- --ignored --nocapture
```

`crates/ferrous-capture/tests/perf_source_cpu.rs` is the only file this audit adds; it is an ignored
test and changes no production code. It measures the CPU half only (decode, NV12→BGRA, staging row
copies, test-pattern regeneration, text outline, static clone). GPU copies and read-backs are quoted
from the measured probes above rather than re-measured, because they need a D3D device that the
capture crate does not depend on.

**Caveats.**

- The PNG probe uses a synthetic detailed page (gradient + grain + hard edges). A flat or text-only
  page compresses better and decodes faster; a photo-heavy page is close to this. Real browser cost
  also includes Chromium's raster/GPU process, which is not in the numbers.
- Upload and VRAM-copy times are order-of-magnitude (E), derived from the measured read-back
  bandwidth and typical PCIe/VRAM rates; they move with the board and the driver.
- Per-source `ms` values are for one instance sampled once. Add another upload per canvas (§7.3)
  for CPU-backed sources; add a decode only if the source thread actually produced a new frame
  (browsers and media do at their own rate; images and text do not).
- This machine has an HDR display, so a live WGC source here would take the 16F + tone-map path. No
  WGC probe was run for this document, so the HDR add-on in §4/§3 is an estimate, not a measurement.
