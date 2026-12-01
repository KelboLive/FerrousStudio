# Ferrous Studio GPU and copy cost audit — 1080p, 1440p, 4K

**Date:** 2026-12-01
**Branch:** `perf/gpu-budget` (from `perf/obs-render` at `15d7601`)
**Machine:** Windows 11, NVIDIA RTX 4070 Ti SUPER (16 GB, driver 621.01), 2560×1440 display
**Renderer:** `GPU: NVIDIA GeForce RTX 4070 Ti SUPER (Dx12)` — wgpu D3D12, BGRA8 canvas
**Build:** `cargo test --release` (optimised, `CARGO_TARGET_DIR` shared with the main checkout)
**Status of this document:** an audit. Nothing here changes production code, and the only new files
are two ignored measurement tests and this document.

Companion documents: [OBS-RENDERING.md](OBS-RENDERING.md) (how OBS renders and why it is cheap) and
[PERFORMANCE-AUDIT.md](PERFORMANCE-AUDIT.md) (the before/after history).

**The short version.**

1. The composition is not the cost. Ten layers over a 4K canvas cost **0.13 ms** of GPU time; over
   1080p, **0.03 ms**.
2. The copies are the cost. A full-canvas BGRA read-back is **0.59 / 1.08 / 2.52 ms** at
   1080p/1440p/4K, and a full-canvas CPU upload is **1.3 / 2.3 / 5.1 ms** — 13 GB/s down, 6.5 GB/s
   up on this machine.
3. With in-process NVENC, Ferrous already has OBS's topology: **zero read-backs, zero NV12
   conversions, one queued texture copy per encoder**. A 4K preview + record + stream frame costs
   the render thread **0.76 ms** (4.6 % of 60 fps, 11 % of 144 fps).
4. Without it every frame pays a copy: the default preview costs **0.71–0.75 ms** (of which ~0.30 is
   the read-back and re-upload), a software encoder **+0.56–1.78 ms**, a canvas-sized CPU source
   **+1.3–5.1 ms**, and two software outputs at 4K **+2.7 ms more**.
5. The five things to remove, by measured value: the preview round trip; the BGRA read-back for
   software encoders (OBS reads 1.5 B/px, Ferrous 4 B/px); canvas-sized CPU-source uploads; the
   blocking auxiliary previews; and canvas-sized Link JPEGs.

**Measured** means a number this machine produced while running this branch. **Estimated** means
arithmetic (bytes ÷ measured bandwidth) or a number carried over from another document. Every table
says which it is. The measurement harnesses are:

| Harness | Measures |
|---|---|
| `crates/ferrous-render/tests/gpu_cost_bench.rs` (ignored) | each pipeline variant of one steady composition: composite pass GPU time (hardware timestamps), BGRA / NV12 / scaled-NV12 / preview read-backs, GPU filters, auxiliary previews, encoder hand-off — at 1080p, 1440p and 4K |
| `crates/ferrous-engine/tests/gpu_frame_cost.rs` (ignored) | the *whole engine* at 60 fps: idle, 10-layer scene with preview, recording, streaming, Link, multiview, projector, and a CPU capture — median/p95 render-thread milliseconds, the composite pass, GPU wait, the six loop stages, and the NV12/BGRA path counters |

```powershell
# render-level pass costs (~40 s)
cargo test --release -p ferrous-render --test gpu_cost_bench -- --ignored --nocapture --test-threads=1
# whole-engine frame costs (~2.5 min); FERROUS_COST_ENCODER=libx264 for the CPU-encoder path
cargo test --release -p ferrous-engine --test gpu_frame_cost -- --ignored --nocapture --test-threads=1
```

---

## 1. The steady frame, bottom-up

The unit of a Ferrous frame is a **BGRA `VideoFrame` on the CPU**. The canvas itself is a GPU
texture (`GpuCompositor::target`, `Bgra8Unorm`, `gpu.rs:1325`), but everything downstream of the
compose is either a read-back or a GPU-to-GPU copy, and every consumer picks one of four paths:

* **in-process NVENC** (Windows + D3D12 + an NVIDIA encoder): the canvas texture is copied into the
  encoder's slot; nothing is read back (`gpu.rs:685` `feed_encoders`, `ferrous-nvenc/src/encoder.rs:1281`);
* **GPU NV12 output**: two shader passes write Y and UV, both are copied into mapped buffers
  (`gpu.rs:4404`), for FFmpeg encoders and for Links;
* **GPU scaled NV12 output**: three passes (horizontal, Y, UV) when the encoder size differs from the
  canvas (`gpu.rs:4430`);
* **BGRA read-back**: `copy_texture_to_buffer` into one of two slot buffers, mapped and memcpy'd into
  a `Vec<u8>` (`gpu.rs:2566`, `gpu.rs:2794`) — the fallback for CPU consumers and software encoders.

Table 1 lists every GPU operation in a steady frame. "When" is the condition under which the
operation is submitted; "bytes" is per frame at the stated size (BGRA 4 B/px, NV12 1.5 B/px).

### 1.1 Table 1 — every GPU submission, copy, clear, barrier and fence in a steady frame

| # | Operation | When it runs | Bytes / frame (1080p → 4K) | Code |
|---|---|---|---|---|
| 1 | **Source upload, BGRA** — `queue.write_texture` of each changed layer | per layer whose picture changed (a moving capture, browser, webcam, test pattern; static images/text upload once) | 8.3 → 33.2 MB per full-canvas layer | `gpu.rs:1751` |
| 2 | **Source upload, NV12** — two `write_texture` calls + one `submit` of a YUV→BGRA pass (1 draw) | per changed NV12 source (Link receiver, media, capture card) | 3.1 → 12.4 MB + 1 draw | `gpu.rs:1876`, `gpu.rs:1909`, `gpu.rs:1942` |
| 3 | **Filter passes** — one full-size render pass per non-identity filter | per filtered layer, per enabled filter | w×h of the layer per pass | `gpufx.rs:610` |
| 4 | **Composite pass** — `begin_render_pass` with `LoadOp::Clear(BLACK)`, one 4-vertex draw per layer, pipeline change per blend mode | every composition | 1 clear + N draws over the canvas | `gpu.rs:2532`, `gpu.rs:2559` |
| 5 | **BGRA read-back** — `copy_texture_to_buffer` (canvas → slot) | when something on the CPU needs the picture (software encoder, vcam on a due frame, transition, studio, BGRA Link) | 8.3 / 14.7 / 33.2 MB | `gpu.rs:2566` |
| 6 | **NV12 output conversion** — Y pass + UV pass | when the frame carries NV12 (`set_nv12_size`, single geometry) | 2 draws; 3.1 / 5.5 / 12.4 MB copied out | `gpu.rs:4415` |
| 7 | **Scaled NV12 conversion** — horizontal pass into an `Rgba8` intermediate, then Y and UV | output size ≠ canvas | 3 draws + 3.1 MB out; intermediate is `out_w × canvas_h × 4` | `gpu.rs:4440` |
| 8 | **NV12 plane read-backs** — `copy_texture_to_buffer` ×2 | with #6/#7 | 3.1 / 5.5 / 12.4 MB | `gpu.rs:4417` |
| 9 | **Preview pass** — one draw, `taps×taps` box filter, into a preview `Rgba8` texture, then a copy to a slot buffer | when a preview is due this frame | 1280-wide preview = 3.7 MB, independent of canvas | `gpu.rs:2605`, `gpu.rs:2636` |
| 10 | **Auxiliary preview pass** — composite into the canvas, one draw into the aux texture, copy to a buffer, **then a blocking `poll(Wait)`** | multiview (every 100 ms), source projector (every 33 ms), studio preview | 0.29 MB (360×203) / 1.9 MB (800×600) | `gpu.rs:2000`, `gpu.rs:3697`, `gpu.rs:3741` |
| 11 | **Encoder hand-off** — `copy_texture_to_texture` (canvas → encoder slot) + a D3D12 fence signal on the queue | per attached in-process encoder, per frame | 8.3 → 33.2 MB copied per encoder | `gpu.rs:700`, `gpu.rs:718` |
| 12 | **Video-processor blit** — D3D11 `VideoProcessorBlt` BGRA→NV12 (and scale) | on the encoder thread, per frame | reads 8.3 → 33.2 MB, writes 3.1 → 12.4 MB | `ferrous-nvenc/src/encoder.rs:1303` |
| 13 | **NVENC encode** — `nvEncEncodePicture` | on the encoder thread, per frame | — (NVENC engine) | `ferrous-nvenc/src/encoder.rs:1383` |
| 14 | **Timestamp resolve + copies + map** | only while `FERROUS_GPU_STATS`/`FERROUS_PERF_LOG` or a stats dock is on | 16–80 B + a map | `gpu.rs:2641`, `gpu.rs:2881` |
| 15 | **Fence wait / map wait** | every `collect`: `poll(Wait)` on the slot's submission (a no-op when the GPU is already done) | — | `gpu.rs:3166`, `gpu.rs:3193` |
| 16 | **Capture: ring copy + fence signal** | per accepted WGC frame | 1 copy at *capture* size (a 4K monitor copies 33 MB even for a 1080p canvas) | `wgc.rs:167`, `gpu_ring.rs:215` |
| 17 | **Capture: HDR tone map** (+ staging copy/map for the CPU path) | HDR display, per accepted frame | 1 draw + 33 MB staging at 4K | `hdr.rs:215`, `hdr.rs:342` |
| 18 | **Link JPEG** — GPU NV12 in JFIF YCbCr, read back, JPEG-encoded on up to N worker threads | per Link frame, per JPEG Link | 3.1 → 12.4 MB read back | `gpu.rs:3092`, `sender.rs:718` |
| 19 | **Link hardware** — NVENC packets re-wrapped into MPEG-TS | per Link frame, per hardware Link | packet-sized allocations per 188-byte packet | `lib.rs:4254`, `es_mux.rs:97` |
| 20 | **Window present** — the app uploads the preview RGBA into an egui texture and draws the UI | every window frame, preview on | 3.7 MB upload at 1280 wide | `app.rs:1373` |
| 21 | **Clear** — the composite pass clears the canvas to black | every composition | 8.3 → 33.2 MB write (the only clear left; every other pass uses `LoadOp::Load`) | `gpu.rs:2539`, `gpu.rs:1018` |
| 22 | **Allocations** — canvas, 2 read-back slots, 2 NV12 slots per geometry, preview texture and buffers, aux texture, encoder slots, source/spare textures | at start-up, on a size change, or on first use of a geometry | see §6 | `gpu.rs:1344`, `gpu.rs:2424`, `gpu.rs:3299` |

Three structural facts fall out of the table:

* **The composite is cheap; the copies are the cost.** The canvas composite (with 10 layers) is
  **0.028 / 0.036 / 0.126 ms** of GPU time at 1080p/1440p/4K. One full-canvas BGRA read-back is
  **0.585 / 1.079 / 2.519 ms** of render-thread time — 20× the composite at 1080p, 20× at 4K.
* **Zero-copy NVENC really is zero read-back.** With an in-process NVENC output, the engine's
  counters show **0 BGRA read-backs and 0 NV12 conversions per frame** (§3): the encoder only adds a
  queued texture-to-texture copy.
* **The preview default is a GPU→CPU→GPU round trip.** Unless `gpu_preview` is on, the preview is
  rendered to a texture, read back to bytes, handed to egui and uploaded again (§5, item 1).

---

## 2. Measured: what one composition costs, per stage

`gpu_cost_bench::pass_cost_by_resolution`, ten layers (one full-canvas picture + nine 640×360
tiles), pipelined like the engine, 160 measured calls after 40 warm-up. **All measured.** `wall` is
what the render thread pays per call (upload + submit + the previous frame's read-back); `gpu` is the
composite render pass from hardware timestamps; `bytes` is what reaches the CPU.

| Variant | 1080p wall / gpu / bytes | 1440p wall / gpu / bytes | 4K wall / gpu / bytes |
|---|---|---|---|
| composite only, no read-back | 0.087 / **0.028** / 0 | 0.087 / **0.036** / 0 | 0.136 / **0.126** / 0 |
| composite, 1 layer only | 0.069 / 0.013 / 0 | 0.070 / 0.023 / 0 | 0.115 / 0.103 / 0 |
| BGRA read-back | 0.669 / 0.028 / 8.3 MB | 1.166 / 0.036 / 14.7 MB | 2.655 / 0.124 / 33.2 MB |
| NV12 at canvas | 0.288 / 0.028 / 3.1 MB | 0.489 / 0.036 / 5.5 MB | 1.149 / 0.116 / 12.4 MB |
| NV12 scaled to 1080p | 0.288 / 0.028 / 3.1 MB | 0.346 / 0.045 / 3.1 MB | 0.476 / 0.128 / 3.1 MB |
| NV12 scaled to 720p | 0.191 / 0.028 / 1.4 MB | 0.189 / 0.037 / 1.4 MB | 0.321 / 0.121 / 1.4 MB |
| preview 1280 (pass + read-back) | 0.530 / 0.028 / 3.7 MB | 0.516 / 0.036 / 3.7 MB | 0.512 / 0.113 / 3.7 MB |
| preview 1280 + NV12 at canvas | 0.645 / 0.028 / 6.8 MB | 0.762 / 0.036 / 9.2 MB | 1.384 / 0.116 / 16.1 MB |
| preview 1280 + BGRA | 0.929 / 0.028 / 12.0 MB | 1.392 / 0.036 / 18.4 MB | 2.891 / 0.125 / 36.9 MB |
| composite + 3 GPU filters (full-canvas layer) | 0.193 / 0.031 / 0 | 0.196 / 0.050 / 0 | 0.423 / 0.123 / 0 |

Derived bandwidth (bytes ÷ (wall − composite-only wall)), **measured**:

| Copy | 1080p | 1440p | 4K |
|---|---|---|---|
| BGRA canvas → CPU | 14.2 GB/s | 13.7 GB/s | 13.2 GB/s |
| NV12 canvas → CPU (incl. the 2 conversion draws) | 15.0 GB/s | 13.7 GB/s | 12.2 GB/s |
| CPU picture → GPU (`write_texture`, from the engine run's capture phase) | 6.3 GB/s | 6.5 GB/s | 6.5 GB/s |

So on this machine the "cost of a picture" is **~13 GB/s down, ~6.5 GB/s up**. Every table below is a
consequence of that: a 4K BGRA read-back is 2.5 ms and a 4K upload is ~5.1 ms, while the composition
that produced the picture is 0.13 ms.

`gpu_cost_bench::auxiliary_picture_cost` (measured, whole compose + read-back + the blocking poll):

| Auxiliary picture | 1080p | 1440p | 4K | Cadence |
|---|---|---|---|---|
| multiview thumbnail, 360 wide | 0.233 ms | 0.252 ms | 0.343 ms | every 100 ms |
| source projector, 800×600 | 0.615 ms | 0.670 ms | 0.828 ms | every 33 ms |

`gpu_cost_bench::encoder_handoff_cost` (measured): attaching one or two in-process NVENC encoders
moves the render-thread call by **less than the run-to-run noise (±0.05 ms)** at every resolution —
the copy is queued, not waited for. The copy itself is GPU work: one device-local BGRA copy of the
canvas per encoder (33.2 MB read + 33.2 MB write at 4K ≈ **0.1 ms estimated** at ~600 GB/s), plus
the video-processor blit on the encoder thread (33.2 MB read + 12.4 MB write ≈ **0.1 ms estimated**).

---

## 3. Measured: the whole engine at 60 fps

`gpu_frame_cost::steady_frame_cost_by_resolution`, one engine per resolution, `FERROUS_PERF_LOG=1`,
3 s per phase after 1.5 s of warm-up, 60 fps canvas, 10-layer scene (a static full-canvas colour, a
moving 640×360 test pattern, four text labels, four colour blocks). Values are the **median /
p95 render-thread milliseconds per frame**. `gpu` is the composite pass; `wait` is the time the
render thread spent blocked on the read-back.

### 3.1 In-process NVENC (the shipped GPU path on NVIDIA)

| Phase | 1080p work / gpu | 1440p work / gpu | 4K work / gpu | NV12 per 100 frames | BGRA per 100 frames |
|---|---|---|---|---|---|
| idle (no preview, no outputs) | **0.00** / 0.017 | **0.00** / 0.026 | **0.00** / 0.051 | 0 | 0 |
| 10 layers + preview | 0.71 / 0.017 | 0.75 / 0.027 | 0.72 / 0.052 | 0 | 0 |
| record only (no preview) | 0.22 / 0.017 | 0.22 / 0.031 | 0.23 / 0.062 | 0 | 0 |
| preview + record | 0.76 / 0.017 | 0.74 / 0.033 | 0.82 / 0.063 | 0 | 0 |
| preview + record + stream | 0.78 / 0.018 | 0.77 / 0.033 | 0.76 / 0.063 | 0 | 0 |
| … + multiview | 0.80 / 0.018 | 0.78 / 0.034 | 0.78 / 0.068 | 0 | 0 |
| … + projector | 1.46 / 0.024 | 1.55 / 0.040 | 1.98 / 0.087 | 0 | 0 |
| preview + Link (JPEG, receiver on loopback) | 0.96 / 0.023 | 1.05 / 0.029 | 1.57 / 0.063 | **100** | 0 |
| preview + full-canvas CPU capture | **2.04** / 0.013 | **2.99** / 0.024 | **5.81** / 0.060 | 0 | 0 |

This run had the machine to itself (the earlier one overlapped a build and read 0.1–0.4 ms higher on
every row). The deltas that matter are now unambiguous: **preview → preview + record is +0.05 / 0.00 /
+0.10 ms**, and **record → record + stream is ≈0**, i.e. an in-process NVENC encoder costs the render
thread nothing measurable.

### 3.2 FFmpeg with a software encoder (`libx264`, the fallback whenever in-process NVENC is unavailable)

Same harness, same scene, `FERROUS_COST_ENCODER=libx264` (median / p95 render-thread ms):

| Phase | 1080p work / p95 | 1440p work / p95 | 4K work / p95 | BGRA per 100 frames |
|---|---|---|---|---|
| idle | 0.00 / 0.01 | 0.00 / 0.01 | 0.00 / 0.01 | 0 |
| 10 layers + preview | 0.75 / 0.97 | 0.74 / 0.95 | 0.74 / 0.91 | 0 |
| record only (no preview) | 0.64 / 0.76 | 1.00 / 1.13 | 1.88 / 1.94 | 100 |
| preview + record | 1.31 / 1.52 | 1.64 / 1.72 | 2.52 / 2.64 | 100 |
| preview + record + stream | 1.47 / 2.01 | 2.44 / 4.19 | **5.19 / 8.74** | 100 |
| … + multiview | 1.65 / 2.45 | 2.44 / 4.25 | 5.44 / 9.25 | 100 |
| … + projector | 1.96 / 3.15 | 3.10 / 5.09 | **7.01 / 11.50** | 100 |
| preview + Link (JPEG) | 0.98 / 1.30 | 1.09 / 1.35 | 1.52 / 1.69 | 0 (an NV12 conversion instead) |
| preview + full-canvas CPU capture | 2.01 / 2.23 | 3.03 / 3.28 | 5.84 / 6.27 | 0 |

The difference between §3.1 and §3.2 is the read-back: `bgra_per_100 = 100` means one full canvas
copy to the CPU per frame, and the work column grows by roughly the read-back time from §2
(+0.56 / +0.90 / +1.78 ms from "preview" to "preview + record", against 0.585 / 1.079 / 2.519 ms
measured in isolation), plus the CPU colour conversion, which runs on the output thread and is not in
this column.

Two things the 4K column shows that the NVENC one cannot: **a second software output is not free**
(2.52 → 5.19 ms, p95 8.74) because two 4K x264 encodes saturate the CPU and memory bandwidth under
the render thread, and **a projector on top of that exceeds the 60 fps frame budget** (7.01 ms
median, 11.5 ms p95).

Things this table settles:

* **Idle is genuinely idle** (0.00–0.01 ms, `main_idle` in `lib.rs:3154`): better than OBS, which
  composites every tick.
* **A second and third output cost almost nothing** on the NVENC path (record → record + stream is
  ≈0 ms, and adding a recording to a preview is +0.05 / 0.00 / +0.10 ms): they share the canvas and
  the encoder runs elsewhere.
* **The preview is the most expensive steady item** once anything is on screen (0.71–0.75 ms), and
  its cost does not depend on the canvas size — only on the preview width (3.7 MB read back at
  1280).
* **Auxiliary windows are the second**: one projector adds 0.66 / 0.77 / 1.20 ms on the frames it
  updates (every other frame at 60 fps); the multiview's 100 ms cadence makes it ~0.1 ms/frame.
* **A CPU-side source at canvas size dwarfs everything** (2.2 / 3.1 / 5.9 ms): the upload is 2–7×
  the cost of the entire rest of the frame.
* `gpu_wait_ms ≈ 0.001` in every phase: the pipelined read-back never blocks on this GPU
  (`compose_pipelined`, `gpu.rs:2067`).

### 3.3 Caveats on these numbers

* `gpu` on the idle row is the **last composition's** time, not this frame's (nothing composed);
  read it as "the last real frame cost this much".
* Run-to-run spread on the 1–1.3 ms rows is ±0.3 ms when another build shares the machine; the
  phases that matter for decisions (capture upload, projector, Link, BGRA fallback) were stable to
  ±5% across runs.
* `lagged` grew by 4–27 frames over a 153 s run (≈0.03–0.2 frames/s); the test binary does not call
  `timeBeginPeriod(1)` like the app does, so its 60 fps pacing is slightly jittery. It is pacing
  noise, not GPU cost.
* The scene's moving source is a 640×360 test pattern, so the engine rows exclude a full-canvas
  upload except in the explicitly labelled "full-canvas CPU capture" row.
* The vertical canvas, transitions and multi-item nested scenes are not in this harness; see §5.

---

## 4. Budget at 60 and 144 fps

Frame budget: **16.67 ms** at 60 fps, **6.94 ms** at 144 fps. "GPU" sums the composite pass and (on
NVENC) the canvas copy; the NVENC encode itself runs on the NVENC engine, not the 3D engine, so it
does not compete with the composite for the same execution units.

### 4.1 60 fps — measured render-thread work as a share of the frame

| Scenario | 1080p | 1440p | 4K | Avoidable today |
|---|---:|---:|---:|---|
| idle | 0.0 % | 0.0 % | 0.0 % | — |
| preview only | 4.3 % | 4.5 % | 4.3 % | ~2 % (preview read-back, §5.1) |
| preview + record (NVENC) | 4.6 % | 4.4 % | 4.9 % | ~2 % |
| preview + record + stream (NVENC) | 4.7 % | 4.6 % | 4.6 % | ~2 % |
| … + multiview | 4.8 % | 4.7 % | 4.7 % | ~2 % + 0.03 % |
| … + projector | 8.8 % | 9.3 % | 11.9 % | ~2 % + 2.0 / 2.3 / 3.6 % |
| preview + Link (JPEG) | 5.8 % | 6.3 % | 9.4 % | ~2 % + 1.5 / 1.8 / 5.1 % |
| preview + record (x264, BGRA) | 7.9 % | 9.8 % | 15.1 % | the read-back (3.5 / 6.5 / 15.1 %) + CPU convert |
| preview + 2 outputs (x264, BGRA) | 8.8 % | 14.6 % | **31.1 %** | as above, plus CPU saturation |
| … + projector (x264) | 11.8 % | 18.6 % | **42.1 %** | as above |
| preview + full-canvas CPU capture | 12.2 % | 17.9 % | 34.9 % | most of it (GPU-resident source) |

### 4.2 144 fps — the same work against a 6.94 ms budget

| Scenario | 1080p | 1440p | 4K |
|---|---:|---:|---:|
| idle | 0.0 % | 0.0 % | 0.0 % |
| preview only | 10.2 % | 10.8 % | 10.4 % |
| preview + record (NVENC) | 11.0 % | 10.7 % | 11.8 % |
| preview + record + stream (NVENC) | 11.2 % | 11.1 % | 11.0 % |
| … + projector | 21.0 % | 22.3 % | 28.5 % |
| preview + Link (JPEG) | 13.8 % | 15.1 % | 22.6 % |
| preview + record (x264, BGRA) | 18.9 % | 23.6 % | 36.3 % |
| preview + 2 outputs (x264, BGRA) | 21.2 % | 35.2 % | **74.8 %** |
| … + projector (x264) | 28.2 % | 44.7 % | **101 %** |
| preview + full-canvas CPU capture | 29.4 % | 43.1 % | 83.7 % |

At 144 fps the NVENC path is comfortable everywhere (≤30 %), with one exception: a CPU-side source at
4K (84 % of the frame). The BGRA/software path is where Ferrous's cost profile stops looking like
OBS's: two software outputs plus a projector at 4K is **over** a 144 fps frame before the encoder
threads are counted, and a single software output at 4K144 already spends a third of the frame.

### 4.3 Where the GPU time actually goes (4K, preview + record, measured + estimated)

| Stage | ms/frame | Share of a 60 fps frame | Source |
|---|---:|---:|---|
| composite pass (10 layers) | 0.060 | 0.4 % | measured |
| clear + draw setup inside it | included above | — | measured |
| preview pass (1280 wide) | ~0.11 | 0.7 % | measured (wall 0.51 incl. read-back) |
| encoder canvas→slot copy | ~0.10 | 0.6 % | estimated (66 MB at ~600 GB/s) |
| video-processor BGRA→NV12 | ~0.10 | 0.6 % | estimated |
| NVENC encode | not decomposed; runs on the NVENC engine | — | measured indirectly (two concurrent 4K sessions held 60 fps with `lagged` flat, so each is < 16.7 ms) |
| **render-thread total** | **0.82** | **4.9 %** | measured |

---

## 5. The top 10 waste items

Ranked by expected saving × confidence ÷ risk. "Saving" is render-thread milliseconds per frame at
1080p / 1440p / 4K unless stated, measured where possible.

### 1. The preview is a GPU→CPU→GPU round trip (default `gpu_preview = false`)

Every due frame the compositor renders a 1280-wide preview, copies it to a staging buffer, maps it,
memcpy's it into a `Vec<u8>` (`gpu.rs:2812`), and the app uploads that RGBA into an egui texture
(`app.rs:1373`). **Measured:** 0.51–0.53 ms per preview frame, independent of canvas size. Of that,
the 3.7 MB read-back is ~0.29 ms (at the measured 13 GB/s), the preview draw ~0.1 ms and the egui
upload ~0.05 ms (estimated). The on-window path (`window_preview`, `gpu.rs:406`,
`register_native_texture`, `app.rs:8696`, gated by `settings.video.gpu_preview`,
`app.rs:8638`) already exists and removes the read-back and the re-upload.
**Saving:** ~0.30–0.35 ms/frame at 60 and 144 fps (1.8 % / 4.3 % of the frame), plus 3.7 MB/frame of
memory traffic in each direction. **Effort:** low (default + validation). **Risk:** medium — flagged
experimental and "takes effect on restart", so it needs a device-compatibility fallback.

### 2. A full-canvas **BGRA** read-back for every software-encoder output

`libx264`/`libx265` are not "zero-copy capable", so `needs_bgra()` is true and the canvas is copied
to the CPU as 4 bytes a pixel every frame (`gpu.rs:2566`), then converted to NV12 on the output
thread (`ferrous-output/src/lib.rs:958`). **Measured:** 0.64 / 1.00 / 1.88 ms for a recording with no
preview (vs 0.22 / 0.22 / 0.23 with NVENC), and +0.56 / +0.90 / +1.78 ms from preview to
preview + record — against 0.585 / 1.079 / 2.519 ms for the copy in isolation.
OBS converts to Y/UV on the **GPU** and maps 1.5 bytes a pixel; Ferrous reads 4 bytes a pixel and
does the colour maths on the CPU, so this path moves **2.7× the bytes** and adds a CPU conversion
(estimated 2–3 ms at 1080p, 8–12 ms at 4K across the output thread).
**Saving:** two thirds of the bytes plus the CPU conversion for software encoders; 3.5 % / 6.5 % /
15.1 % of a 60 fps frame on the render thread, and the difference between 31 % and 15 % of a 4K 60 fps
frame when a second output runs. **Effort:** medium — the GPU NV12 conversion already exists; teach
the software-output path to take it (`takes_nv12` currently requires a hardware pixel format) and
hand FFmpeg NV12. **Risk:** low (the convert path is byte-for-byte tested).

### 3. CPU sources upload the whole picture through `write_texture`

**Measured:** a full-canvas source re-uploaded every frame costs **2.04 / 2.99 / 5.81 ms** of
render-thread time, of which ~1.3 / 2.3 / 5.1 ms is the upload itself (~6.5 GB/s up the PCIe bus,
the rest is the composite and the preview) — 12–35 % of a 60 fps frame and up to 84 % of a 144 fps
frame. This is what a test pattern, a browser source (PNG/WebP decode), a webcam and a
software-decoded media file all pay. Real WGC/game capture avoids it (shared texture, 1 GPU copy).
**Saving:** 1.3 / 2.3 / 5.1 ms of upload per frame for the sources that can be made GPU-resident.
**Effort:** high (per source type; browser CEF texture is the biggest single win). **Risk:** medium.

### 4. Auxiliary windows recompose the full canvas and then block the render thread

A projector (every 33 ms) and a multiview cell (every 100 ms) each run a complete canvas composite,
an extra pass and a **synchronous** `poll(Wait)` (`gpu.rs:3741`), then allocate a fresh `Vec` for the
result. **Measured:** 0.62–0.83 ms (projector) and 0.23–0.34 ms (multiview) per update — 0.66 / 0.77 /
1.20 ms per frame at 60 fps with a projector open.
**Saving:** 0.3–0.6 ms/frame average with a projector; more if the aux picture is composed at the
thumbnail's own scale instead of the canvas. **Effort:** medium. **Risk:** low.

### 5. Link JPEG at canvas size

A JPEG Link asks for a JFIF NV12 geometry at the **canvas** size (`lib.rs:3021`), so the engine pays
a full NV12 conversion + read-back (**measured +0.25 / +0.30 / +0.85 ms**) and the JPEG workers pay
a 1080p–4K encode per frame (estimated 1–3 ms at 1080p, 6–12 ms at 4K, spread over threads).
**Saving:** 0.25–0.85 ms/frame on the render thread, and most of the JPEG CPU time, by sending at the
receiver's size. **Effort:** low (the sender already scales for other codecs). **Risk:** low.

### 6. Nested scenes with more than one item, and transitions, are CPU blends

`compose_transparent` (`lib.rs:840`) composes on the CPU and the result is uploaded as an ordinary
layer; a transition blends two full frames on the CPU and recomposes for the encoders
(`lib.rs:3308`, `lib.rs:3354`). **Estimated:** 2–6 ms per frame at 1080p and 8–20 ms at 4K while a
multi-item nested scene or a transition is on screen (upload-dominated, from the measured 5.6 GB/s
upload rate). The single-item bounded path already removes the common case.
**Saving:** large during transitions and multi-item nests. **Effort:** high. **Risk:** medium
(alpha/premultiply and colour-space correctness).

### 7. The scaled NV12 path keeps an `Rgba8` intermediate as large as the canvas

`ScaledNv12` renders the horizontal pass into `out_w × canvas_h × 4` bytes per slot
(`gpu.rs:4270`): **16.6 MB per slot, 33 MB per geometry at 4K→1080p**, plus a third draw.
**Saving:** one draw and 33 MB of VRAM per scaled geometry. **Effort:** medium (write Y and UV
directly from two horizontal passes, or store the intermediate as two 8-bit planes). **Risk:** low
(quality-checked by `scaled_nv12_matches_the_cpu_converter`).

### 8. Per-frame heap allocations on the render thread

`collect` allocates a fresh `rgba` buffer for every preview (`gpu.rs:2815`), the aux preview
allocates its result (`gpu.rs:3766`), and `prepare` allocates `views`, `keys`, `regions`, `staged`,
`bind_groups` and `gone` vecs every composition (`gpu.rs:2127`–`2246`). The engine adds
`SceneLayers::layers()` (a `Vec<Layer>` per compose, twice with a vertical canvas) and `inputs_of`
per memo check. **Estimated:** 0.05–0.3 ms/frame plus allocator jitter on the thread that paces
everything. **Saving:** small but cheap to get; the preview buffer alone is 3.7 MB/frame.
**Effort:** low. **Risk:** low.

### 9. Instrumentation gaps hide GPU cost, and cost when shown

Timestamp queries are correctly off by default (`timings_wanted`, `gpu.rs:1037`), but (a) when they
are on, every composition resolves a query set, copies 16–80 bytes and maps a buffer
(`gpu.rs:2641`, `gpu.rs:2881`), and (b) the **NV12 output conversion passes are never timestamped** —
`yuv_timed` only counts NV12 *source* uploads (`gpu.rs:1939`), so the stats dock reports 0 for the
output conversion. That is why every `yuv_ms` in §2 is `NaN`: the numbers the audit wanted do not
exist yet.
**Saving:** nothing by default; adds a correct per-stage split once the two missing `timestamp_writes`
are added around `Nv12Pass::encode`. **Effort:** low. **Risk:** low.

### 10. The vertical canvas doubles everything it touches

A vertical canvas is a second `Renderer` with its own canvas texture, read-back slots, NV12 pool,
preview and encoder (`lib.rs:2640`), and it composes the same scene again. It is well gated
(`vertical_needed`, `lib.rs:2359`) but when a vertical output is live the per-frame cost is roughly
§3.1 doubled at the *vertical* resolution. **Estimated:** +0.8–1.0 ms/frame at 1080×1920 with NVENC,
+8–15 ms at 4K BGRA.
**Saving:** share the program composition when the vertical layout shows the same items (only the
transform differs), or render the vertical canvas only to the encoder size. **Effort:** high.
**Risk:** medium.

Also seen and not worth a top-10 slot: `es_mux` allocates per frame and per 188-byte packet
(`es_mux.rs:97`) on the Link GPU path; the read-back path does a per-row memcpy when
`padded_row != width*4` (`gpu.rs:2807`); the state dock's `set_timings` runs every frame (cheap, it
returns early).

---

## 6. VRAM

**All figures in this section are analytical** — exact byte counts from the allocation sites, at
1080p / 1440p / 4K canvases. The per-process PDH counter (`\GPU Process Memory(*)\Dedicated Usage`)
was sampled during a full run and stayed at **176.7–177.2 MB for every resolution and every phase**,
which does not track the obvious canvas allocations; it is not usable for a breakdown and is reported
only as the process floor.

### 6.1 Always resident

| Item | 1080p | 1440p | 4K | Grows with | Bounded by |
|---|---:|---:|---:|---|---|
| Canvas texture (`Bgra8Unorm`, `gpu.rs:1325`) | 8.29 MB | 14.75 MB | 33.18 MB | canvas area | 1 per renderer |
| 2 read-back slots (`gpu.rs:1346`) | 16.59 MB | 29.49 MB | 66.36 MB | canvas area | 2, fixed |
| Vertical canvas + its 2 slots (when enabled) | 24.88 MB | — | — | vertical area | 1 |
| Preview texture + 2 preview buffers (1280 wide) | 11.06 MB | 11.06 MB | 11.06 MB | preview width only | 1 |
| Aux preview texture + buffer | 0.6–3.8 MB | same | same | aux picture size | 1, replaced on resize |

### 6.2 The NV12 output pool (`NV12_POOL_KEYS = 4`, `NV12_POOL_SLOTS = 2`, 8-frame aging)

Per geometry slot: Y texture + UV texture (1.5 B/px) + Y buffer + UV buffer (the same again, padded to
256 B rows) = **3 bytes per output pixel**.

| | 1080p | 1440p | 4K |
|---|---:|---:|---:|
| one geometry (2 slots) | 12.44 MB | 22.11 MB | 49.77 MB |
| four geometries (the cache cap) | 49.77 MB | 88.44 MB | 199.1 MB |
| scaled geometry's `Rgba8` intermediate (extra, per geometry: 2 slots of `out_w × canvas_h × 4`) | +11.06 MB (1080p→720p) | +22.1 MB (1440p→1080p) | +33.18 MB (4K→1080p) |
| recycled NV12 byte buffers (6 max) | 18.7 MB | 33.2 MB | 74.6 MB |

The pool is **bounded** (4 geometries × 2 slots, aged out after 8 frames) but each entry is sized by
the *output* geometry, so two outputs at two sizes plus a JFIF Link is up to three live geometries.

### 6.3 Per encoder (in-process NVENC, `ferrous-nvenc/src/encoder.rs:185`–`311`)

| Item | 1080p | 1440p | 4K | Notes |
|---|---:|---:|---:|---|
| 4 shared BGRA canvas slots | 33.2 MB | 59.0 MB | 132.7 MB | `EncoderOptions::slots`, default 4 |
| NV12 input surfaces, live stream (no look-ahead, 2 B-frames → 12) | 37.3 MB | 66.4 MB | 149.3 MB | `surface_count()` |
| NV12 input surfaces, recording (look-ahead 20, 2 B-frames → 28) | 87.1 MB | 154.9 MB | 348.3 MB | `surface_count()` caps at 32 |
| Bitstream output buffers | driver-sized, a few MB each | | | one per surface |

So **one 4K recording encoder is ~480 MB of VRAM** (slots + surfaces), and it is created per encoder
session: two outputs that cannot share a recipe pay it twice. Live streams are much cheaper than
recordings because look-ahead is off. This is the single largest VRAM item in a 4K setup and it is
proportional to `slots × canvas²` and `surfaces × output²`.

### 6.4 Other GPU-resident pictures

| Item | Size | Grows with | Bounded |
|---|---|---|---|
| Capture ring (4 shared BGRA slots, `gpu_ring.rs:132`) | 4 × capture size (4K monitor: 132.7 MB) | capture resolution, not the canvas | 4 |
| Link GPU decode ring (`ferrous-link`, 4 slots) | 4 × received size | received resolution | 4 |
| Cached source textures (one per live frame) | w×h×4 each | number and size of sources | one per source; spares capped at 4 per size, aged 300 frames |
| NV12 source set (Y + UV + BGRA out) | 3 B/px | source size | one per frame, spares capped at 4 |
| Filter targets (`gpufx`) | layer size per pass | number of filters | pooled per frame |
| HDR capture (scRGB source + tone-mapped BGRA + staging) | 4K: 66 + 33 + 33 MB | capture resolution | one tone mapper per capture |

**What grows with resolution:** canvas, both read-back slots, every NV12 geometry (×3 B/px), the
scaled intermediate, encoder slots (×4 canvases), NV12 surfaces (×12–28), capture ring. Doubling the
canvas edge roughly quadruples all of it.

**What is bounded regardless of resolution:** the number of read-back slots (2), NV12 geometries (4)
and slots per geometry (2), preview width (a setting), spare textures (4 per size), filter targets
(per frame), and the encoder count (one per distinct output/recipe).

**HDR:** Ferrous has no `RGBA16F` canvas. HDR only exists on the *capture* side, where a scRGB frame
is tone-mapped to `Bgra8Unorm` by a shader pass (`hdr.rs:215`) and copied to staging only when a CPU
consumer exists (`hdr.rs:342`). So HDR costs capture-side bandwidth (2× the bytes for the source
texture) but does not double the canvas.

---

## 7. Comparison with OBS's copy budget

From [OBS-RENDERING.md](OBS-RENDERING.md) §5: for 1080p SDR, NV12 at canvas size, one visible source,
preview on, OBS is 13 draws, 0 CPU copies, 0 GPU copies for the canvas and **1 GPU copy per hardware
encoder**. Ferrous now matches that topology when in-process NVENC is used, and diverges when it is
not.

| Area | OBS | Ferrous (measured) | Verdict |
|---|---|---|---|
| Scene composite | once per tick, always | once per frame when needed; **0.00 ms** when idle | **better** (idle) |
| Composite GPU time, 10 layers | ~13 draws (order of magnitude) | 0.028 / 0.036 / 0.126 ms | comparable |
| Hardware encoder hand-off | 1 GPU copy per encoder, no read-back | 1 GPU copy per encoder, no read-back (counters: 0 BGRA, 0 NV12) | **parity** |
| Encoder conversion | 1 shader conversion for all encoders (Y+UV) | NVENC converts per encoder on its own thread (VP blit); a second NVENC encoder repeats the blit | **worse** (3 encoders = 3 blits; OBS one conversion) |
| Second output, same settings | 0 extra | 0 extra render-thread work; 1 extra slot copy + blit | **parity** |
| Preview | blit of the canvas texture, no read-back | RGBA read-back + egui re-upload by default (`gpu_preview` off) | **worse** (0.71–0.75 ms/frame, ~0.3 of it avoidable) |
| Software encoder (x264) | GPU colour-converts to Y/UV, copies 1.5 B/px into staging, maps the *previous* frame | reads back **BGRA** (4 B/px) and converts on the CPU; 0.64–1.88 ms/frame measured | **worse** (2.7× the bytes + CPU conversion) |
| Second software output, 4K | 0 extra conversion, one more staging ring | a second full read-back; **work goes 2.52 → 5.19 ms** (measured) | **worse** |
| CPU capture source | 2 CPU copies + upload (async sources) | 1 upload, ~6.5 GB/s (2.0 / 3.0 / 5.8 ms) | **better** (one copy) |
| GPU capture source | 1 GPU copy (WGC/DDA), 0 CPU | 1 GPU copy into a 4-slot ring, 0 CPU | **parity** |
| Nested scene (multi-item) | GPU texrender, parent samples it | CPU compose + upload (single-item bounded path excepted) | **worse** |
| Transition | shader passes between textures | CPU blend + recompose for encoders | **worse** |
| Multiview | live-renders every scene every frame | one aux compose per 100 ms; 0.25–0.34 ms per update | **better** |
| Projector | draws the source into the viewport | full canvas aux compose + blocking read-back, 0.62–0.83 ms per update | **worse** |
| Scaling | 1 pass, only when sizes differ | 3 passes + an intermediate when sizes differ | **worse** (2 extra passes) |
| Static assets | upload once | upload once (memo + per-frame cache) | **parity** |
| Idle | never idles | stops composing | **better** |

Where Ferrous is better: idle, preview gating, multiview cadence, one upload instead of two for CPU
sources, and the bounded/pass-through nested-scene fast path. Where it is worse: the preview
round trip, the per-encoder video-processor blit, auxiliary pictures that recompose the canvas and
block, the three-pass scaler, and every CPU-blended path (transitions, multi-item nested scenes,
projectors of a scene).

---

## 8. Remove this next

Ordered by value per unit of risk. The first three are small, contained changes with measured wins;
the rest are structural.

1. **Turn `gpu_preview` on by default** (with a fallback), removing the preview read-back and the egui
   re-upload — **~0.30–0.35 ms/frame** at every canvas size (measured), 1.8 % of 60 fps and 4.3 % of
   144 fps.
2. **Add the two missing `timestamp_writes` around the NV12 output conversion** so the audit's own
   numbers exist (`gpu.rs:2590`, `gpu.rs:4415`). No runtime cost when timings are off; it makes every
   later decision measurable.
3. **Send Link JPEGs at the receiver's size, not the canvas size** (`lib.rs:3021`) — 0.3–0.6 ms/frame
   on the render thread plus most of the JPEG CPU time (measured + estimated).
4. **Take the blocking poll out of auxiliary previews** (or make the projector/multiview pictures
   pipelined like the program picture) — 0.3–0.6 ms/frame with a projector open (measured).
5. **Compose the auxiliary picture at the thumbnail scale** instead of the canvas, when the source is
   a scene: the cost is proportional to the target, not the canvas.
6. **Recycle the preview and aux-preview result buffers** (and the per-frame vecs in `prepare`) —
   3.7 MB of allocation per frame today, small but free.
7. **Move the software-encoder read-back off the render thread** (or convert on the GPU and hand
   FFmpeg NV12) — the whole 0.6–2.5 ms/frame read-back leaves the pacing thread.
8. **Make the horizontal pass of the scaled NV12 conversion write two 8-bit planes** instead of an
   `Rgba8` intermediate — one less draw, 33 MB less VRAM per geometry at 4K.
9. **Share one video-processor conversion across encoders with the same output geometry** (one blit
   into a shared NV12 surface, then per-encoder copies) — the OBS model, saves one blit per extra
   encoder (estimated 0.1–0.2 ms of encoder-thread time each at 4K).
10. **Make the browser source a shared texture and media decode GPU-resident** — removes the largest
    single item measured here (1.3–5.1 ms/frame of upload for a canvas-sized CPU source).

Do not chase the composite pass: it is 0.03–0.13 ms for ten layers at every resolution. The cost of
this renderer is in the copies, and the copies exist because the frame is bytes.

---

## 9. Limitations

* One GPU (RTX 4070 Ti SUPER), one machine, D3D12 only. AMD/Intel go through the FFmpeg path, which
  here is represented by `libx264`; AMD/Intel *hardware* encoders do take the GPU NV12 path
  (`gpu_nv12_applies`), so their read-back cost should resemble §3.1 plus an AMF/QSV blit, but that
  is an inference, not a measurement.
* The composite pass is the only pass with hardware timestamps. The NV12 output conversion, the
  encoder copy and the video-processor blit are inferred from wall-clock deltas or bandwidth.
  Adding the missing timestamp writes is item 2 of §8.
* NVENC encode time is not measured (no API-exposed timing here); the NVENC engine is separate from
  the 3D engine, so it does not appear in the composite figure.
* The VRAM figures are arithmetic from the allocation sites. The PDH counter did not track them.
* The engine harness runs inside `cargo test`, so a concurrent build on the same machine added
  ±0.1–0.4 ms to the ~1 ms rows in the first run; §3.1 is the repeat with the machine to itself.
  Phases that matter for decisions were stable to ±5 % across runs.
* Transitions, multi-item nested scenes and the vertical canvas are **not measured**; their numbers
  in §5 are estimates from the measured upload/read-back bandwidths.
