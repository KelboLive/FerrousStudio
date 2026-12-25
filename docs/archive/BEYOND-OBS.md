# Beyond OBS: pipeline ideas that go further

**Status:** design backlog for the rebuild.
**Written:** 2026-12-03.
**Companion to:** [`PIPELINE-REBUILD-BRIEF.md`](PIPELINE-REBUILD-BRIEF.md) (the OBS audit and the
catch-up backlog). This document is the *next* step: where OBS stops, and how Ferrous can be
structurally better rather than merely equal.

**Rule:** match OBS where it is already good, then beat it on **ownership, sharing, damage, fusion,
orchestration and isolation**. Do not chase language or micro-optimisation. Every proposal below
must be measured against the brief's §6 metrics and must not regress its §7 invariants.

> **Binding constraint:** [`GPU-BUDGET.md`](../GPU-BUDGET.md). No task may raise app GPU usage. Under
> it, **B8 (content-aware probe)** and **B9 (multi-adapter)** are rejected, **B6/B7** need proof,
> and B1/B2/B3/B4/B5/B10/B11 are allowed because they remove work rather than move it to the GPU.

---

## 1. Where OBS stops

From the audit (see the brief for file references):

- The compositor→encoder hand-off is copy-free, but **each encoder still copies** into a private
  surface.
- **One conversion per encoder**, not one per output group.
- **Base-resolution composition**, then scale, then convert, as separate passes.
- **One full-frame pass per filter**, with no fusion.
- **No damage tracking**: the full canvas is redrawn even if one small overlay moved.
- **Capture copies on the callback thread**; hardware-decoded media is downloaded to RAM.
- **No encoder dedup** for stream + record.
- **No multi-adapter orchestration**; NVENC hard-codes adapter 0.
- **In-process plugins** can take the whole process down; device loss is often fatal.

Ferrous already fixes several of these (idle canvas, memo, GPU capture + fences, same-LUID NVENC,
video-processor scale+convert into the registered NV12 surface, per-encoder threads, GPU filters,
area downscaling, HDR tone-map). The opportunity is to go past the remaining ones.

---

## 2. The Ferrous advantage to build on

These already exist and make the "beyond" ideas practical:

| Capability | Where |
|---|---|
| Compositor can wrap raw D3D12 textures (`create_texture_from_hal`) | `ferrous-render/src/gpu.rs` `add_encoder` |
| Shared D3D11 textures + shared fences, keyed by LUID | `ferrous-capture/src/gpu_ring.rs`, `ferrous-nvenc/src/encoder.rs` |
| Per-encoder thread, no encoder work on the render thread | `ferrous-nvenc/src/encoder.rs` |
| Video processor does scale + BGRA→NV12 into the registered NV12 texture | `ferrous-nvenc/src/encoder.rs` `VideoProcessorBlt` |
| Memoised static scenes + idle-canvas gating | `ferrous-render/src/lib.rs`, `ferrous-engine/src/lib.rs` |
| GPU preview on the window's device | `ferrous-render/src/gpu.rs` `PreviewPass` |
| GPU filters with reusable intermediate targets | `ferrous-render/src/gpufx.rs` |
| Benchmark with SSIM/VMAF | `ferrous-bench`, `docs/BENCHMARKS.md` |
| X3D CPU placement and GPU scheduling priority | `ferrous-engine/src/lib.rs` |

The proposals below assume those stay.

---

## 3. Baseline → beyond

| # | Area | OBS baseline | Ferrous today | Beyond OBS | Value | Effort |
|---|---|---|---|---|---|---|
| B1 | Encoder input | copy per encoder | copy per encoder + one VP blit each | **one BGRA→NV12 conversion per output group, N sessions read the same texture** | H | M |
| B2 | Capture | copy on callback | ring copy | **held-frame capture: publish the capture surface directly, fence + release** | H | H |
| B3 | Composition | full canvas every frame | full canvas unless whole scene memoised | **damage/tile compositing: redraw only changed screen regions** | H | H |
| B4 | Static layers | none | **static-prefix atlas shipped (B4)** | **static-layer atlas: precompose unchanging layers once, draw dynamic layers on top** | H | M |
| B5 | Filters | one pass per filter | one pass per filter | **fuse built-in filter chains into one shader pass; blend in the last pass** | M–H | M |
| B6 | Browser | CEF OSR, continuous | **CDP lossless WebP/PNG; JPEG+dedup shipped (P0-5)** | **on-demand, frame-paced capture (JPEG/dirty rects, then shared texture)** | H | M–H |
| B7 | Media decode | downloads to CPU | **MF shared BGRA GPU frame shipped (P0-4); FFmpeg still CPU** | **decoder texture published as a GPU frame; zero readback** | H | M |
| B8 | Encoder control | static settings | static per target | **content-aware quality controller (complexity → QP/bitrate within a budget)** | M | M–H |
| B9 | Multi-adapter | adapter 0 bug | same-LUID only | **per-output adapter: NVENC + QSV concurrently, copy only when needed** | M | H |
| B10 | Plugin/runtime | in-process | in-process libobs host | **out-of-process plugin host + device-loss recovery** | H (reliability) | H |
| B11 | Latency | per-stage stats | frame/perf log | **end-to-end latency budget with adaptive queues and a low-latency mode** | M | M |
| B12 | Setup | manual | benchmark available | **auto-tune: first-run benchmark picks encoder/preset/bitrate for this PC and content** | M | S–M |

---

## 4. Deep dives

### B1 — Encoder fabric: one conversion, many sessions

**Today.** `GpuCompositor::feed_encoders` copies the canvas into each encoder's BGRA slot, and each
encoder's video processor blits BGRA→NV12 into its own registered NV12 texture. Two outputs with
the same settings do the copy and the conversion twice.

**Beyond.** Allocate a small ring of **shared NV12/P010 textures** owned by an "encoder group"
keyed by `(output size, format, colour space)`. One video processor (or one compute pass) converts
the composed canvas into the ring. Every NVENC/QSV/AMF session in the group registers the **same**
textures and reads them. Packet scheduling stays per session.

```
canvas (BGRA, wgpu D3D12)
  └─ one copy or direct render into a shared BGRA slot (D1-B)
       └─ one VP/compute pass → shared NV12/P010 ring + fence
            ├─ NVENC session A (stream)   ── packets → muxer A
            ├─ NVENC session B (record)   ── packets → muxer B
            └─ QSV/AMF session C          ── packets → muxer C
```

**Why it is better than OBS.** OBS converts per encoder and then copies again into the private
surface. This is one conversion and zero encoder-side copies for N sessions. With D1-B (compose
directly into the shared slot) the canvas copy also disappears.

**Constraints.** Sessions must be on the same adapter and accept the same buffer format. Different
output sizes need separate rings (or one ring per size, derived from one base conversion). Dynamic
bitrate per output is fine; input sharing is independent.

**Accept.** Two NVENC outputs with identical video settings: one conversion, two encodes, zero
extra copies; GPU time and VRAM scale with sessions only for bitstream buffers. Different sizes:
one compose, two conversions, no re-render.

### B2 — Held-frame capture

**Today.** WGC and DXGI duplication copy each accepted frame into a shared ring, then the
compositor samples it. One copy per frame; the capture API's surface is released immediately.

**Beyond.** Publish the capture API's surface itself:

- WGC: keep the `Direct3D11CaptureFrame` alive (it holds the surface out of the pool) and publish
  its texture + a shared fence. Release/`Close()` only after the compositor's fence says it is
  done. Keep 2–3 frames in flight so a slow consumer does not stall capture.
- DXGI duplication: hold the `AcquireNextFrame` surface and publish it; call `ReleaseFrame` on
  release. Same pool.
- Cursor: draw it as a compositor layer at composite time rather than into the capture texture, so
  the held surface is untouched (and the cursor can be smooth/independent).
- HDR: tone-map into a held output texture as today, or tone-map in the compositor if the
  compositor can take FP16; do not force a readback.

**Why it is better.** Zero `CopyResource` for capture. OBS copies on the callback thread and can
throw the copy away; this removes the copy and the callback/render contention.

**Constraints.** The capture API's frame lifetime is the hard part. WGC frames must be closed; DXGI
frames must be released. A bounded pool and a stall watchdog are mandatory: if the compositor holds
a frame too long, drop the newest frame rather than block capture. Some capture sources (BitBlt,
shared-memory fallback) stay on the copy path.

**Accept.** Zero capture copies for WGC/DXGI in the steady state; held frames ≤ 3; no dropped
frames at 4K60; cursor and HDR correct; fallback to the ring when the API cannot hold.

### B3 — Damage/tile compositing

**Today.** A memoised scene is free, but any change redraws the full canvas. A moving webcam over a
static background still pays a full-canvas compose.

**Beyond.** Maintain a persistent composed canvas and a **damage list**:

- A source frame change (new `Arc`/frame identity) damages its on-screen box.
- A transform/filter/opacity change damages the old and new boxes.
- A scene/source add/remove damages its box (or the whole canvas).
- A filter with spatial reach (blur, scroll wrapping the whole edge) expands damage by its kernel.
- A transition or an unknown plugin filter forces a full redraw.

Draw only the union of damaged tiles (e.g., 128×128) with a scissor, after copying the previous
canvas or preserving the untouched regions. Compositing is bottom-up, so a damaged tile must redraw
every layer that overlaps it, in order, not just the changed layer.

**Why it is better.** OBS re-renders the full scene every frame. For the common layout (static
background, small webcam, alerts, chat overlay) the cost becomes proportional to the moving area.
This is the single biggest differentiator available.

**Constraints.** Correctness is harder than speed. Tiles must respect blend modes (some read the
destination), filters, rotations, and HDR. Start with a conservative whitelist: normal blend,
no spatial filters, axis-aligned transforms, opaque canvas. Fall back to full compose on anything
uncertain. Add a debug mode that highlights damaged tiles.

**Accept.** A 320×240 webcam over a static 1440p scene composes ~1–3% of the pixels; pixel-identical
to the full compose; no stale regions over a 30-minute run; full fallback on transitions/filters.

### B4 — Static-layer atlas

**Today.** The whole scene is memoised only when nothing changes.

**Beyond.** Split the draw list into a **static prefix** (layers that have not changed and are below
the lowest dynamic layer) and a **dynamic suffix**. Precompose the static prefix into a cached
texture once; each frame draw the cached prefix plus the dynamic layers. Invalidate when any static
layer's frame, transform or filter changes, or when a dynamic layer moves below it.

This is a simpler, lower-risk subset of B3 and covers the most common real layouts: static
background + game/display capture + overlays, or static background + small camera.

**Why it is better.** OBS has no cross-frame layer cache. Ferrous can make the background free
without the risk of tile-level damage tracking.

**Accept.** Static background is drawn once; per-frame GPU work scales with the dynamic layers;
visual parity; easy invalidation on scene edits.

### B5 — Filter-chain fusion

**Today.** Each built-in filter is a full-screen pass, with a fresh uniform buffer and bind group per
filter per frame. A three-filter chain is three passes and two intermediates.

**Beyond.** Fuse consecutive built-in filters into **one shader pass**:

- Build a chain signature from the filter kinds and parameters.
- Generate WGSL (or use an uber-shader with a chain descriptor) that applies colour correction, LUT,
  chroma key, scroll and matte in sequence in one fragment shader.
- Ping-pong only when a filter genuinely needs the previous result at a different resolution (e.g.,
  a future blur).
- Fuse the final filter with the layer's composite blend and transform where possible: sample the
  filtered source with the layer's UV transform and write directly into the canvas, removing the
  last intermediate and the separate composite draw.
- Cache the compiled pipeline per chain signature; precompile on scene load, not on first frame.

**Why it is better.** OBS cannot fuse arbitrary plugin filters, but it also does not fuse its own.
Ferrous controls its built-ins, so it can turn N passes into 1. Plugin filters stay per-pass with a
fallback.

**Accept.** A chain of three built-in filters runs one pass; output matches the per-pass result
within the existing filter parity tolerance; no compile hitch on first use; plugin chains unchanged.

### B6 — On-demand browser frames

**Today.** CDP `Page.startScreencast` sends PNG frames continuously; each is base64-decoded, PNG-
decoded, converted to BGRA and uploaded, even for a static page.

**Beyond.**

1. **Interim:** request JPEG, acknowledge each frame to control flow, skip identical frames by hash,
   and upload only dirty rectangles if the protocol provides them.
2. **Frame-paced:** use `HeadlessExperimental.beginFrame` (with `--enable-begin-frame-control`) to
   produce a frame exactly when the canvas needs one, at canvas cadence. This removes the
   producer/consumer rate mismatch and the "latest frame" latency.
3. **Shared texture:** host the browser offscreen with a GPU surface (CEF OSR shared texture, or a
   WebView2 composition target that can be captured) and publish it as a GPU frame with a fence.

**Why it is better.** OBS runs CEF continuously; Ferrous can make a static browser source cost
almost nothing and an animated one cost exactly one frame per canvas tick, with no PNG decode.

**Constraints.** `beginFrame` does not work for every page; fall back to screencast. A shared-texture
host is a larger dependency decision (CEF size/licence vs WebView2 capture limits). Keep the
existing shared Edge/Chrome process model.

**Accept.** Static page: ~0 CPU, no uploads. Animated page: one decode/upload per canvas frame, no
PNG decode, bounded latency. Visual parity for transparency and overlays.

### B7 — GPU-resident media

**Today.** MF decodes NV12 on the GPU, copies to a staging texture, maps it, and publishes CPU NV12;
the compositor uploads it again. FFmpeg sources pipe BGRA.

**Beyond.** Keep the decoder texture:

- MF: `IMFDXGIBuffer` already exposes the `ID3D11Texture2D`; publish it as a shared GPU frame with a
  fence. No staging, no `Map`.
- FFmpeg: use `-hwaccel d3d11va -hwaccel_output_format d3d11` and `AV_PIX_FMT_D3D11` in-process, or a
  helper that shares the texture handle. Use MF where it supports the container/codec; fall back to
  the pipe for the rest.
- Only read back when a CPU filter or plugin asks for pixels; cache the readback per frame.

**Why it is better.** OBS downloads HW-decoded frames. Ferrous already has the shared-frame
plumbing; this closes the last media copy.

**Accept.** 4K60 hardware-decoded file/stream: zero CPU plane copies, flat CPU, correct seek/loop;
CPU fallback unchanged.

### B8 — Content-aware encoder control

**Today.** Encoder settings are static per output. The benchmark can compare presets offline.

**Beyond.** A small GPU complexity probe (downscaled frame, motion/detail metric) feeds a controller
that adjusts QP/bitrate within the user's budget, with hysteresis and a hard cap. Use the offline
VMAF benchmark to fit the policy; keep it explainable and disable-able. For recordings, two-pass
remains the quality choice; for live, adaptive QP within a CBR/VBR envelope.

**Why it is better.** OBS exposes dynamic bitrate but not content awareness. This can spend bits on
motion and save them on static scenes without changing the average.

**Constraints.** No oscillation, no latency growth, no quality cliffs. Default off until measured.

**Accept.** At the same average bitrate, VMAF improves on high-motion content; no visible pumping;
latency and buffer stay bounded.

### B9 — Multi-adapter orchestration

**Today.** Compositor and encoders are same-LUID; no cross-adapter path.

**Beyond.** Choose an adapter per output: dGPU NVENC for the stream, iGPU QSV for the recording (or
vice versa), with a shared-texture hand-off when both are on the same adapter and a single explicit
copy/PCIe transfer when they are not. Surface the choice and the fallback in the UI. Use the second
adapter only when it helps (primary encoder saturated, or the primary lacks the codec).

**Why it is better.** OBS hard-codes adapter 0 and silently falls back. Ferrous can use the hardware
the user actually has, and can explain the cost.

**Constraints.** Cross-adapter textures go over PCIe; a CPU copy may be cheaper for small frames. Do
not silently move a 4K frame across adapters every frame.

**Accept.** Stream + record split across two adapters with measurable headroom; no hidden fallback;
clear logs.

### B10 — Out-of-process plugins and device-loss recovery

**Today.** The OBS host is already a **per-source child process** (`ferrous-obs` spawns
`ferrous-obs-host.exe`), so a plugin crash does not take Ferrous down. What is missing is recovery
and quality: restart is immediate and unbounded, the source goes black while restarting, the plugin
registry is not republished, frames are CPU BGRA over loopback TCP (no GPU path), and a D3D12 device
loss is still fatal. Design review: `docs/PLUGIN-ISOLATION.md`.

**Beyond.**

- Host libobs/plugins in a child process with a shared-texture/IPC frame path; restart on crash and
  re-attach sources. OBS does not isolate plugins.
- Device-loss recovery: detect `DEVICE_REMOVED`/`DEVICE_RESET`, rebuild the compositor, encoders,
  capture rings and preview, and resume outputs with a keyframe. Keep the last frame on screen.
- A watchdog for the render thread and each output, with a bounded restart policy.

**Why it is better.** Reliability is a feature. OBS users lose the whole session to a bad plugin or
a driver reset; Ferrous can survive either.

**Accept.** Killing a plugin host does not stop the stream/recording; a forced device reset recovers
within a few seconds; the UI shows what happened.

### B11 — End-to-end latency budget

**Today.** Per-stage timings exist (frame, compose, GPU, encoder stats) but not one end-to-end
number.

**Beyond.** Timestamp at capture, compose submit, NVENC submit, packet lock, mux write and (for Link)
receive/display. Report p50/p95 per stage and a total. Use it to:

- choose lookahead/B-frames per target (recording can spend latency, live cannot);
- set queue depths adaptively (no fixed 16/240);
- offer a "low latency" mode for Link/VCam that shortens queues and disables lookahead.

**Why it is better.** OBS reports lag per stage but not a budget. A measurable budget makes the
quality/latency trade-off explicit.

**Accept.** A dashboard/log line with capture→output latency; low-latency mode measurably lower;
no queue growth.

### B12 — Auto-tune

**Today.** The benchmark exists; the user still picks settings.

**Beyond.** On first run (or on demand), encode a short representative clip with the available
encoders/presets, measure speed and VMAF, and pick the best settings that keep real-time headroom.
Re-run when the GPU driver, resolution or content profile changes. Explain the choice.

**Why it is better.** OBS gives presets and guides; Ferrous can give evidence for this PC and this
content.

**Accept.** One click produces a settings set that does not drop frames and meets a quality target;
the result is reproducible and explainable.

---

## 5. Order of work

**Phase 1 — leverage the existing plumbing (lowest risk, highest ratio):**

1. B1 encoder fabric (depends on P0-1/P0-2).
2. B4 static-layer atlas (independent; big win for common layouts).
3. B5 filter fusion (independent; remove per-filter overhead).
4. B7 GPU media (independent; closes the media readback).
5. B6 interim JPEG/dirty-rect browser (before the shared-texture host).

**Phase 2 — the structural differentiators:**

6. B3 damage/tile compositing (after B4; reuse the tile/damage model).
7. B2 held-frame capture (after the encoder/capture fences settle).
8. B8 content-aware control (after the measurement harness).

**Phase 3 — platform and reliability:**

9. B9 multi-adapter.
10. B10 plugin isolation + device-loss recovery.
11. B11 latency budget.
12. B12 auto-tune.

**Do not start B3 before B4.** B4 gives the static/dynamic split and invalidation model that B3
needs. **Do not start B1 before P0-2** decides the encoder-slot ownership; otherwise it will be
reworked twice.

---

## 6. Guardrails

- **CFR is non-negotiable** for streaming and normal recording. "No work on a static scene" means
  repeat the last encoded frame at the mux/encoder level, not drop frames.
- **Damage must be conservative.** If a filter, blend mode or transform might read outside its box,
  expand the damage or fall back to a full compose.
- **Fusion must have a fallback.** Unknown/plugin filters run per-pass.
- **No silent cross-adapter copies.** Log the path and the bytes.
- **No quality trade without measurement.** Any speed change that alters pixels needs a VMAF/SSIM
  comparison and a product decision.
- **No unbounded queues.** Every new fan-out (encoders, browser frames, plugin IPC) gets a bound and
  a drop/back-pressure policy.
- **Keep the CPU fallback.** Every GPU path still has to produce the same picture without the GPU.

---

## 7. Measurement additions

Beyond the brief's metrics:

| Metric | Why |
|---|---|
| Damaged tile ratio per frame | Prove B3 is actually saving work |
| Static-prefix hit rate | Prove B4 invalidates rarely |
| Filter passes per layer | Prove B5 fused |
| Capture copies/frame (target 0) | Prove B2 |
| Decoder readbacks/frame (target 0) | Prove B7 |
| Browser decodes/frame | Prove B6 |
| Encoder groups / conversions per frame | Prove B1 |
| Capture→packet and packet→mux latency | Prove B11 |
| VMAF at fixed bitrate | Prove B8/B12 did not trade quality |

---

## 8. Task status log

| Task | Status | Depends on | Result |
|---|---|---|---|
| B1 encoder fabric | done | P0-1, P0-2 | One BGRA to NV12 video-processor blit per encoder group feeds a 3-fence NV12 ring that every session in the group encodes from, each on its own D3D11 device via NT handles (one device for two sessions returns `NV_ENC_ERR_INVALID_DEVICE`; measured, then fixed). Stream+record 640x360: 2 conversions / 2 copies / 6 BGRA / 12 NV12 to **1 / 1 / 3 / 10**, 0 dropped; at 1080p ~106 to ~68 MB encoder VRAM and one full-frame NV12 write removed per frame. Bounded: 100 ms slot wait then drop + repeat; render thread never waits. `5be7f4d`. A different output size, colour space, adapter or non-NVENC encoder still needs its own ring. |
| B2 held-frame capture | done (opt-in) | P0-2, P0-3 | WGC and DXGI publish the API surface; no `CopyResource` in steady state, `MAX_HELD = 3`, newest frame dropped when all lanes are held. DXGI held frames are not poolable, so the path stays opt-in (`FERROUS_CAPTURE_HOLD_DXGI=1`) with a watchdog. `a41ed25`. |
| B3 damage compositing | done | B4 (done) | Persistent canvas + 32 px damage tiles merged into runs, bottom-up redraw, conservative full-compose fallback. 320×240 webcam over static 1440p: **2.7 % of tiles**, compose GPU **0.006 ms (3.8× below B4, ~5× below no-prefix)**, wall 0.150 vs 0.211 ms; parity byte-identical over 40- and 132-frame stale tests, shared-ring test too. `FERROUS_NO_DAMAGE=1` / `FERROUS_DAMAGE_DEBUG=1`. |
| B4 static-layer atlas | done | — | Bottom static run cached as one BGRA atlas; hit skips uploads, filters and layer quads. Exact parity; 21 % lower wall, 29 % lower compose GPU, layer draws 4→2, background filter pass eliminated on hit. `FERROUS_NO_STATIC_PREFIX=1` disables. |
| B5 filter fusion | done | P1-3 | Built-in pointwise chains run as one uber-shader pass with an 8-op descriptor; identity steps are skipped, scroll is a barrier, a second LUT/mask starts a new pass. Bench chain 3 → 1 pass/frame; 1080p chain GPU 0.151 → 0.081 ms/frame; fused vs per-pass byte-identical (round-to-8-bit after each op matches the intermediates). Plugin filters keep the CPU/per-pass fallback. |
| B6 browser on-demand | done (interim) | P0-5 | Opaque pages switch to JPEG q95 after 8 opaque frames, identical payloads skipped, buffers reused: 13.18 to 3.81 ms/frame animated, ~6.5x less CPU/s, PSNR 44.4 dB; static pages ~0. The shared-texture host (D7) is still open. `f881719`. |
| B7 GPU media | done | P0-4 | MF hardware decode publishes a shared BGRA ring slot + fence through the D3D11 video processor, no staging and no `Map`: 4K60 ~3-8 % CPU, 0 readbacks, 60 fps vs 19-31 % and 38-52 fps on the readback path. `eaac23d`. |
| B8 content-aware control | open — deferred by GPU-BUDGET (needs proof) | D8, P2-4 | |
| B9 multi-adapter | open — rejected by GPU-BUDGET | B1 | |
| B10 plugin isolation/recovery | design done — M1 crash recovery next | — | Host is already per-source out-of-process. Plan: bounded backoff + registry republish + last-frame hold (M1), device-loss rebuild (M2), zero-copy output restart with keyframe (M3), shared-texture IPC (M4). See `docs/PLUGIN-ISOLATION.md`. |
| B11 latency budget | open | D8 | |
| B12 auto-tune | done (engine), Qt wizard open | P2-4 | `ferrous_bench::autotune` runs a bounded 30-95 s candidate sweep with VMAF/SSIM measurement and realtime drop verification, emitting the `ferrous.autotune/1` result; exposed to Qt as `ferrous-autotune-ffi` (worker thread, bounded event queue, cancel). `65980b3`. |

**Status changes 2026-12-07** (one line per item whose status moved; the document named proves it):

- **B10** — M1 recovery (`159ff4a`, `b2af103`), M2 stages 1-3 (`9b30ab7`..`eb00fe0`) and M3 output
  recovery (`30e6dea`) are done, and M2's stage 4/5 landed with `c30bf9b` (FFI `"gpu"` object, Qt
  banner + preview re-open); only M4 (shared-texture IPC) is left of the plan — proof
  `REBUILD-PROGRESS.md` rows "M1 plugin recovery"/"M3 output recovery" and `docs/PLUGIN-ISOLATION.md`.
- **B11** — partly measured: the Link hand-off now has honest numbers (p50 29 / p95 50 / max 50 ms at
  2 min; p95 195 / max 274 ms with the sender starved at 4K120) while the end-to-end capture→mux
  budget is still open — proof `docs/archive/wip/perf/RESULTS-PERF-BATCH.md` §"Ferrous Link".
- **B12** — the Qt wizard half is done (Setup & Benchmark drives auto-tune end to end, one 30 Hz poll,
  bounded cancel, apply through `apply_settings_async`) — proof `REBUILD-PROGRESS.md` row
  "Applications" (`73b229f`, `34c0ad4`).
- **B3/B4 (preview consumer, not a B item)** — the B4 `SideMemo` now backs the studio preview (A1/B4,
  `1016299`: read-backs 2.00 → 1.00, work mean 5.7-6.0 → 3.03 ms) and the preview pane stopped
  presenting twice per painted frame (C1/C2, `c30bf9b`: presents per paint 2.0 → 1.16) — proof
  `REBUILD-PROGRESS.md` batch of 2026-12-07.
