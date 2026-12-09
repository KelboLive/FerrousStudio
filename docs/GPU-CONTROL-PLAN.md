# GPU control plan — the reconciled budget, the ranked actions, and the ship order

> **Ported from `main` (`f5d6cde`), 2026-12-09.** Reconciled against `perf/gpu-budget`, which is
> merged here, so its budget and numbers are history rather than this branch's state. Do not use it
> as the plan of record: `PIPELINE-REBUILD-BRIEF.md` is, `GPU-BUDGET.md` is the binding rule, and
> `AUDIT-SUMMARY.md` §1 is the current ranked backlog (fixed/planned/declined per row, re-measured
> on 2026-12-08/09). Two §0 rows did not survive to this tree: there is no Low GPU mode (see the
> port note in `LOW-GPU-MODE.md`), and the offscreen filtered-layer memo cull (P0-6,
> `layer_contributes`) is absent. The items that are here, each checked in the tree: P0-1
> instrumentation (`yuv_ms`), P0-2 `gpu_preview`, P0-5 software NV12 readback, P0-7 the Lanczos
> hoist, P0-8 the layer-bind cache. Its four measurement companions - `GPU-COST-AUDIT.md`,
> `SOURCE-GPU-COST.md`, `OBS-WINS.md`, `STREAM-PATH.md` - are not ported; their successors are the
> `AUDIT-*` reports this branch ships.

**Status:** synthesis. This document changes no production code and makes no measurement of its own. It
reconciles eight reports written on `perf/gpu-budget`, resolves their contradictions where they can be
resolved, and states one order to fix things in.

**Branch:** `perf/gpu-budget`, from `perf/obs-render` at `15d7601`.
**Machine behind every `[M]`:** Windows 11 Pro 26200, Ryzen 9 7950X3D, NVIDIA RTX 4070 Ti SUPER
(16 GB, driver 621.01), 2560×1440 HDR display, wgpu D3D12, `--release`.
**Audience:** whoever schedules 1.1.4 and 1.2, and whoever reviews the PRs.

**Sources reconciled here**

| Doc | What it is | Numbers in it |
|---|---|---|
| [GPU-COST-AUDIT.md](GPU-COST-AUDIT.md) | Per-stage GPU cost of this branch, measured with two new harnesses | **The authority for per-frame cost.** `[M]` at 1080p/1440p/4K |
| [OBS-GPU-CATALOG.md](OBS-GPU-CATALOG.md) | Itemised OBS 31 mechanisms, Ferrous status, ranked adoption list | `[E]` mostly; the encoder-bandwidth arithmetic |
| [WINDOWS-GPU-SCHEDULING.md](WINDOWS-GPU-SCHEDULING.md) | Windows/NVIDIA scheduling, capture, measurement traps | `[M]` for PDH vs NVML; `[D]`/`[I]` for settings |
| [LOW-GPU-MODE.md](LOW-GPU-MODE.md) | Design of the Low GPU / Streaming preset and adaptive policy | `[E]` model built on the *older* read-back numbers |
| [SOURCE-GPU-COST.md](SOURCE-GPU-COST.md) | Source-by-source CPU/GPU/copy cost map | `[M]` CPU micro-benchmarks, `[E]` GPU |
| [RENDERER-MICRO-AUDIT.md](RENDERER-MICRO-AUDIT.md) | Pass/draw/alloc-level micro-wins that do not move a pixel | all `[E]` (its harness would not build that day) |
| [TEXTURE-FIRST-STAGE1.md](TEXTURE-FIRST-STAGE1.md) | Implementation plan for the canvas ring + `tex` payload | design; stage 1 is perf-neutral by construction |
| [TEXTURE-FIRST-FRAME.md](TEXTURE-FIRST-FRAME.md) | The parent design: picture-as-texture, stages 1–6 | design |
| [OBS-RENDERING.md](OBS-RENDERING.md), [STREAM-PATH.md](STREAM-PATH.md), [OBS-WINS.md](OBS-WINS.md) | How OBS works; NVENC settings matrix; before/after renderer probes | `[M]` encode/quality; read-back numbers on the **synchronous** probe |

**Tags used below:** `[M]` measured on this machine (the harness is named), `[E]` estimated from bytes ×
a measured bandwidth or from pass counts, `[D]` documented by Microsoft/NVIDIA/OBS, `[C]` verified in this
tree.

**Effort scale** (same as LOW-GPU-MODE §8): **S** ≤ ~150 changed lines + tests, **M** ≤ ~500, **L** more

---

## 0. What has landed on `perf/gpu-budget`

This plan is no longer only a plan. The P0 set and several P1 items are implemented and committed on
the branch (tip `91d5bd4`), with the quality gates below met:

| Item | Result |
|---|---|
| P0-1 instrumentation | NV12 output conversion is timed; `yuv_ms` is real (0.012 ms 1080p, 0.023/0.053/0.035 1440p, 0.075/0.099/0.082 4K). Read-back/copy/submit counters exposed. |
| P0-2 preview default | `gpu_preview` on for new/omitted profiles, automatic fallback; ~0.30 ms/frame read-back removed. |
| P0-3 deferred auxiliary previews | Projector **2.345 → 0.551 ms (4.26×)**, `max_delta 0`; multiview 0.305 ms; render thread no longer polls the aux read-back. Multiview/projector publish one interval late. |
| P0-4 Link JPEG geometry | Receiver-size JFIF, **47.03 dB** vs the canvas JPEG downscaled; wire header carries receiver size. |
| P0-5 software NV12 | libx264/x265 read NV12 (1.5 B/px): GPU vs CPU **54.80 dB / 0.9999 / max 1 LSB**; decoded CQP-23 frame **byte-identical** to the old I420 pipe. |
| P0-6 filtered offscreen memo | ChromaKey/Colour/LUT/Matte offscreen layers cull; a hidden live filtered source memoises (Scroll still draws). |
| P0-7 Lanczos hoist | 84 → 24 `sin`/pixel, output hash identical. |
| P0-8 bind cache | Layer binds kept two frames; NV12 source bind group created once; aux read one memcpy. |
| Browser auto-size | New sources capture at the shown size with 2× supersample: **7.4 / 29.1 → 3.3 ms** decode for a 1600×900 / 4K page shown at 640×360; **51.63 dB / 0.99989** vs full-size. |
| Media/camera shared texture | Decoded NV12 stays on the GPU: **0.73 → 0.055 ms** (1080p), **1.77 → 0.064** (1440p), **3.72 → 0.113** (4K), byte-identical (0 LSB). Camera path shares the helper, synthetic 0 LSB, hardware untested. |
| Low-GPU mode | Off/Balanced/Low/Quality; Low caps preview 30 fps/640, multiview 2/s/240, projector 10/s, hidden grace 3 s, adaptive steps; output recipes identical. |
| Two-plane scaled NV12 | Adaptive: fused 2-pass at ≤1.5× (11/22 MB saved, no regression), exact old path above 1.5×; no case regresses >0.02 ms. |
| NVENC shared NV12 API | API and byte-exact NV12→NV12 copy in place; **not yet wired into the compositor** (P1-1). |

Still open from this plan: P1-1 compositor wiring, P1-5 texture-first stage 1, P2 GPU transitions and
nested scenes, vcam GPU NV12, Windows diagnostics wiring, and the existing-profile `gpu_preview`
migration.

---
or cross-crate.

---

## 1. Executive summary

Ferrous's GPU time is not in the composition. Ten layers over a 4K canvas cost **0.06–0.13 ms** of
render-pass time `[M]`; over 1080p, **0.03 ms**. It is in the **copies either side of it**: a
full-canvas BGRA read-back costs **0.59 / 1.08 / 2.52 ms** of render-thread time `[M]` (and still
~1.6 ms of copy-engine time at 1080p, hidden by pipelining), a full-canvas CPU upload **1.3 / 2.3 /
5.1 ms** `[M]`, the default preview's GPU→CPU→GPU round trip **~0.32 ms per preview frame** `[M]`, a
projector that recomposes the canvas and then blocks **0.62–0.83 ms per update** `[M]`, and a
per-encoder BGRA copy plus video-processor blit that **no encoder needs if they share the NV12 picture**
(~3.0 GB/s at 1080p / 5.3 GB/s at 1440p with three encoders `[E]`). The path that already has OBS's
topology — **in-process NVENC** — is genuinely OBS-class: **zero read-backs, zero NV12 conversions, one
queued texture copy per encoder**, and a 4K preview + record + stream frame costs the render thread
**0.76 ms (4.6 % of 60 fps)** `[M]`. So is idle (`0.00 ms`, better than OBS, which never idles), the
one-pass-N-draws composite, the shared WGC ring, the geometry-keyed NV12 pool, and the memo. **Five
changes matter most, in this order: (1) make the preview use the window's device instead of the CPU
round trip; (2) give software encoders the GPU's NV12 instead of a 4-byte-per-pixel BGRA read-back;
(3) stop auxiliary previews recomposing the full canvas and blocking the render thread; (4) send Link
JPEGs at the receiver's geometry, not the canvas's; (5) give every in-process encoder one shared NV12
picture per geometry instead of a per-encoder BGRA copy + VP blit.** Items 1–4 are small, measured,
picture-neutral, and ship in 1.1.4; item 5 is the largest remaining GPU-bandwidth item and is 1.2 work.
The largest cost *not* in that list is a canvas-sized CPU source — browser decode at **9.7 / 17.2 /
38.9 ms per painted frame** `[M]` — and it is real, but it is per-source work that needs a source
rewrite, not a renderer change; it is ranked P1 behind the five.

---

## 2. Measurement correction

### 2.1 "3D %" is not SM work, and the two counters disagree by ~15×

On the same 4K60 HEVC encode (FFmpeg, `testsrc2`, `-re`, p5 HQ 20 Mbit/s) `[M]`
(WINDOWS-GPU-SCHEDULING §7.3, Appendix B):

| Sample | NVML `utilization.gpu` (SM) | NVML `utilization.encoder` | PDH `engtype_3D` | PDH `engtype_VideoEncode` |
|---|---:|---:|---:|---:|
| 1 | 7 % | 20 % | **98.9 %** | 52.0 % |
| 2 | 5 % | 32 % | **99.9 %** | 52.1 % |
| 3 | 7 % | 33 % | **99.6 %** | 52.4 % |

The same run is "99 % GPU" in Task Manager and "5–7 % of the SMs" in NVML. Both are correct. The PDH
GPU Engine counter measures **time a queue held work**, per process and per engine; NVML's
`utilization.gpu` measures **the share of the sample period in which at least one kernel executed**
`[D]`. Different engines are independent (3D, copy, VideoEncode, VideoDecode, compute, display), and
Task Manager's headline is the **busiest engine**, not an average `[D]`.

**Consequence for Ferrous:** a PDH `3D` reading cannot be converted to milliseconds, added to an
encoder percentage, or compared with a game's GPU utilisation. It is an attribution tool and a
regression tripwire, nothing more.

### 2.2 Where the older 13–21 % figures came from, and how to read them

The "~13 %" and "~21 %" that appear in PERFORMANCE-AUDIT §1 and PROGRESS.md ("Performance and latency
audit", 2026-12-01) are **PDH `\GPU Engine(*)\Utilization Percentage` for `engtype_3D`, aggregated per
process, on this machine**, for a 2560×1440 display capture:

| Metric (1.1.1 branch) | Value | What it is |
|---|---:|---|
| Empty scene, 3D engine | ~1 % (0–2 %) | desktop-compositor floor; Ferrous composes nothing |
| Display capture, 30 fps preview, 3D | ~13 % (8–18 %) | 3D queue occupied by WGC ring copy + compose + preview + read-back |
| Display capture, 60 fps preview, 3D | ~21 % (18–27 %) | the same at twice the cadence |
| Empty scene, before 1.1.1 | ~24 % | the always-composing canvas |
| Display capture + Link, CPU | 5.73 % of one core | actual CPU time, a different unit |

Read them as: *the Ferrous PID had work enqueued on the 3D engine for that fraction of the sample.*
They are still useful — 24 → 13 → 1 tracked real removals — but they are not "13–21 % of the GPU",
they cannot be summed with `VideoEncode`, and they overstate Ferrous's share of a card that is also
running a game. The measured render-thread cost of the same 60 fps preview/composition path is
**0.71–0.75 ms per frame**, i.e. **4.3–4.5 % of 16.67 ms** `[M]`. When the two disagree, the
render-thread number is the budget and the PDH number is the attribution.

### 2.3 The metrics to use from now on

| Metric | Source today | Unit | Use it for | Do **not** use it for |
|---|---|---|---|---|
| **NVML `utilization.gpu`** | `ferrous-sysmon/src/nvml.rs`, `nvidia-smi utilization.gpu` | % of sample with a kernel running `[D]` | "is the SM doing work", idle detection | capacity, encoder load, frame cost |
| **NVML `utilization.encoder`** | same | % of sample, NVENC ASIC `[D]` | encoder headroom | 3D/game impact |
| **NVML clocks / P-state / power** | same | MHz, P0–P12, W | "busy but slow" diagnosis | load by itself |
| **Per-stage render-thread ms** | `gpu_frame_cost` harness (`work` median/p95); `EngineStatus.render_ms`/`gpu_ms`/`gpu_wait_ms`; `FERROUS_PERF_LOG` | ms/frame | **the budget**; every change in this plan is judged here | GPU-engine attribution |
| **Read-back bytes per frame** | counters `bgra_per_100`, `nv12_per_100`, `last_readback_bytes`; `Nv12Stats` | MB/frame | PCIe traffic and "did we remove the copy" | time (convert with the copy-engine rate below) |
| **Read-backs per frame, GPU copies per frame** | partially counted; add a counter (P0-1) | count | the OBS-parity claim | — |
| **CPU upload ms** | derived: CPU-capture row − composite/preview; `write_texture` in `gpu.rs:1751` | ms/frame | source-path decisions | GPU time |
| **Encoder throughput / latency / sessions** | `encoder.stats.averageFps`, `averageLatency`, `encodersessions`; `stream_settings` harness | fps, µs, count | ASIC headroom, session budget | GPU time |
| **PDH per-engine** | `\GPU Engine(*)\Utilization Percentage`, grouped by `(pid, engtype)`, **max per process** `[D]` | % | which engine a PID is using | "GPU %", totals |

Frame-level questions (a 16.7 ms miss, present mode, DWM composition) need PresentMon or a WPR GPU
trace. A 1 Hz counter cannot see them `[D]`.

### 2.4 The read-back contradiction: 0.585 ms and 1.58 ms are both right

The reports quote two very different BGRA read-back costs. They are not the same measurement:

| Probe | 1080p | 1440p | 4K | Apparent rate | What it measures |
|---|---:|---:|---:|---:|---|
| Synchronous: `copy → fence wait → map → row copy` (STREAM-PATH §4.1; OBS-WINS; SOURCE-GPU-COST §3.2; RENDERER-MICRO-AUDIT row 9) | **1.58** | **2.33** | 5.24 `[E]` | 5.2–6.3 GB/s | the latency of one read-back, start to finish |
| Pipelined 2-slot: map the **previous** frame (GPU-COST-AUDIT §2) | **0.585** | **1.079** | **2.519** | 13.2–14.2 GB/s "derived" | the **incremental wall cost** in a steady pipelined frame |

The physical copy is the same in both. In the pipelined path most of it overlaps the next frame's
upload and submit, so only ~0.585 ms lands on the thread. **The 13 GB/s is not a bandwidth; it is
bytes ÷ incremental wall.** The copy engine is still busy for ~1.5 ms per 1080p BGRA frame.

Rules that follow, and that this plan uses everywhere:

1. **Budget the render thread with the pipelined numbers** (0.585 / 1.079 / 2.519).
2. **Budget the GPU/copy engine and PCIe with the synchronous numbers** (1.58 / 2.33 / 5.24), because
   that is the work the copy engine performs whether or not the thread waits for it.
3. **Use the synchronous number for any frame that breaks the pipeline**: a transition, Studio Mode,
   a scene-target Link, a vcam catch-up frame. Those paths call `discard_pending()` and pay the full
   wait (RENDERER-MICRO-AUDIT §5).
4. **Never average the two.** A table that mixes them is wrong by up to 2.7×.

Everything in LOW-GPU-MODE, SOURCE-GPU-COST, OBS-WINS and RENDERER-MICRO-AUDIT that depends on
read-back time was computed on the synchronous number. Those estimates are therefore **conservative
(too high) for steady-state** and **correct for spikes**. LOW-GPU-MODE's 4K "5.24 ms BGRA read-back"
is the copy-engine figure, not the thread figure.

The same split applies to NV12: physical ~0.5–0.6 ms at 1080p (3.11 MB at 5.2–6.3 GB/s), pipelined
~0.24–0.29 ms.

### 2.5 Two more numbers that are not what they look like

- **"Preview 0.71–0.75 ms/frame"** (GPU-COST-AUDIT §3.1) is the *whole 10-layer frame with the preview
  on*, not the preview's own cost. The incremental cost of the preview is `0.71 − 0.22 ≈ 0.49 ms`
  (preview-only vs record-only), and the part the window-device path removes is ~0.30–0.35 ms
  (3.7 MB read-back + egui re-upload). Quote it that way.
- **"Projector 7.01 ms median / 11.5 ms p95"** (GPU-COST-AUDIT §3.2) is the **whole 4K software-encoder
  frame** with preview + record + stream + multiview + projector on x264, not the projector. The
  projector's own cost is **0.62–0.83 ms per update** `[M]`. The 7.01 ms is the argument for why the
  software path needs fixing; the 0.828 ms is the argument for the aux fix.

---

## 3. Current budget

All per-frame costs are for the 10-layer reference scene (one full-canvas picture, nine small tiles,
four text labels, four colour blocks) at 60 fps, measured with `gpu_frame_cost` `[M]` unless marked.
The preview is at 1280 wide. "Render" is render-thread milliseconds; "GPU SM" is what the 3D engine
spends; "ASIC" is NVENC; "CPU" is work outside the render thread.

### 3.1 Anchor: per-frame cost at 60 fps

| Scenario | Render ms 1080p | Render ms 1440p | Render ms 4K | GPU SM ms (composite + preview pass + encoder copies) `[M/E]` | ASIC % (one NVENC output) | CPU elsewhere |
|---|---:|---:|---:|---|---:|---|
| idle (nothing drawn) | **0.00** | **0.00** | **0.00** | 0 (last frame: 0.02 / 0.03 / 0.05) | 0 | 0 |
| preview only | 0.71 | 0.75 | 0.72 | 0.13 / 0.14 / 0.16 | 0 | egui upload ~0.05 `[E]` |
| preview + record — **in-process NVENC** | 0.76 | 0.74 | 0.82 | 0.18 / 0.24 / 0.35 | **10 / 17 / 39** | VP blit ~0.02 / 0.04 / 0.11 `[E]` |
| preview + record + **stream** (NVENC) | 0.78 | 0.77 | 0.76 | 0.23 / 0.34 / 0.54 | **20 / 34 / 78** `[E]` | 2nd VP blit |
| … + multiview (100 ms cadence) | 0.80 | 0.78 | 0.78 | +0.08 / +0.08 / +0.11 amortised | as above | — |
| … + projector (33 ms cadence) | **1.46** | **1.55** | **1.98** | +0.62 / +0.67 / +0.83 per update | as above | — |
| preview + record — **software (x264)** | 1.31 | 1.64 | 2.52 | 0.13 / 0.14 / 0.16 (read-back is copy engine) | 0 | BGRA→NV12 **2–3 / ~4–6 / 8–12 ms** `[E]` + x264 |
| preview + record + stream — software | 1.47 | 2.44 | **5.19** | 0.13 / 0.14 / 0.16 | 0 | two converts + two x264 |
| preview + Link (JPEG) | 0.96 | 1.05 | 1.57 | 0.15 / 0.17 / 0.19 (adds 2 NV12 plane passes) | 0 (CPU JPEG) | JPEG **1–3 / 2–5 / 6–12 ms** `[E]` |
| preview + full-canvas CPU capture | **2.04** | **2.99** | **5.81** | 0.13 / 0.14 / 0.16 (upload is copy engine) | 0 | producer thread |

Notes on the anchor table:

- 4K rows are ±0.05–0.10 ms run-to-run. The measured "preview + record + stream = 0.76" being *below*
  "preview + record = 0.82" is noise, not a saving. Do not quote deltas under 0.1 ms at 4K.
- "GPU SM" is only timestamped for the composite. The **preview pass is ~0.11 ms at 1280 wide and is
  the largest SM item in a preview-on frame** (GPU-COST-AUDIT §4.3, `[M]` at 4K); the encoder
  canvas→slot copy (~0.03 / 0.06 / 0.11 ms at ~600 GB/s `[E]`) and the video-processor blit
  (~0.02 / 0.04 / 0.08 ms `[E]`) are inferred. Adding the two missing `timestamp_writes` (P0-1) makes
  them real.
- The BGRA read-back and the CPU upload are **copy-engine/DMA work**, not SM work: ~1.6 / 2.3 / 5.2 ms
  and ~1.3 / 2.3 / 5.1 ms respectively. They are in the render-thread column because of when the
  thread waits for them, and in the PCIe budget because of what they move.
- The idle GPU figure is the last real composition; nothing is composed on an idle tick (the memo +
  `main_idle` path), which is why it is 0.
- The software rows are the **same scene with `FERROUS_COST_ENCODER=libx264`**, i.e. the fallback when
  in-process NVENC is unavailable (AMD, Intel, CPU renderer, non-empty `custom_args`, driver < 610).
  They are the population that pays the BGRA read-back.
- The CPU-capture row is one full-canvas BGRA source re-uploaded every frame. It is what a test
  pattern, a browser, a webcam in the MF CPU path and a software-decoded media file pay.

### 3.2 Share of the frame budget at 30 / 60 / 144 fps

Same measured per-frame milliseconds, expressed against 33.33 / 16.67 / 6.94 ms. Percentages are
derived (`ms ÷ budget`), so they inherit the "same work per frame" assumption: a 30 fps canvas does
the same per-frame work as 60, half as often.

| Scenario | 1080p @30 | @60 | @144 | 1440p @30 | @60 | @144 | 4K @30 | @60 | @144 |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| idle | 0.0 | 0.0 | 0.0 | 0.0 | 0.0 | 0.0 | 0.0 | 0.0 | 0.0 |
| preview only | 2.1 | 4.3 | 10.2 | 2.3 | 4.5 | 10.8 | 2.2 | 4.3 | 10.4 |
| preview + record (NVENC) | 2.3 | 4.6 | 11.0 | 2.2 | 4.4 | 10.7 | 2.5 | 4.9 | 11.8 |
| preview + record + stream (NVENC) | 2.3 | 4.7 | 11.2 | 2.3 | 4.6 | 11.1 | 2.3 | 4.6 | 11.0 |
| … + multiview (NVENC) | 2.4 | 4.8 | 11.5 | 2.3 | 4.7 | 11.2 | 2.3 | 4.7 | 11.2 |
| … + projector (NVENC) | 4.4 | 8.8 | 21.0 | 4.7 | 9.3 | 22.3 | 5.9 | 11.9 | 28.5 |
| preview + record (software) | 3.9 | 7.9 | 18.9 | 4.9 | 9.8 | 23.6 | 7.6 | 15.1 | 36.3 |
| preview + 2 outputs (software) | 4.4 | 8.8 | 21.2 | 7.3 | 14.6 | 35.2 | 15.6 | **31.1** | **74.8** |
| … + projector (software) | 5.9 | 11.8 | 28.2 | 9.3 | 18.6 | 44.7 | 21.0 | 42.1 | **101** |
| preview + Link (JPEG) | 2.9 | 5.8 | 13.8 | 3.2 | 6.3 | 15.1 | 4.7 | 9.4 | 22.6 |
| preview + full-canvas CPU capture | 6.1 | 12.2 | 29.4 | 9.0 | 17.9 | 43.1 | 17.4 | 34.9 | 83.7 |

**Reading it:** at 60 fps the NVENC path is comfortable at every resolution (≤ 12 % with a projector)
and the software path is not (15–42 %). At 144 fps the NVENC path still fits except a CPU source (84 %),
while two software outputs at 4K (75 %) and a projector on top (101 %) are *over the frame before the
encoder threads are counted*. The 144 fps column is where the read-back and the CPU blends stop being
affordable.

### 3.3 Encoder ASIC at 30 / 60 / 144 fps

The ASIC is a whole-GPU busy fraction, not a slice of the frame; do not add it to the 3D column.
`asic% ≈ enc_at_capacity × target_fps ÷ capacity_fps` (LOW-GPU-MODE §6.1), validated against the
measured 2×1440p60 run (model 34 %, measured 33–39 %) `[M]`.

| Recipe | 1080p capacity | 1440p | 4K | ASIC @30 / 60 / 144 fps, 1080p | 1440p | 4K |
|---|---:|---:|---:|---|---|---|
| P5, HQ, 1 output | 302 fps | 167 fps | 74 fps `[E]` | 5 / 10 / 24 % | 9 / 17 / 41 % | 19 / 39 / 93 % |
| P5 + qres, 1 output | 322 fps | 184 fps | 82 fps `[E]` | 4 / 9 / 22 % | 8 / 16 / 38 % | 18 / 36 / 88 % |
| P3, 1 output | 665 fps `[E]` | 399 fps `[E]` | 177 fps `[E]` | 2 / 4 / 9 % | 3 / 7 / 17 % | 8 / 15 / 38 % |
| 2 outputs, P5 | — | — | — | 10 / 20 / 48 % | 17 / 34 / 83 % | 39 / **78** / **>100** |

- 4K capacity is extrapolated by pixel area from 1440p. It is the least certain row in the document.
- Measured at 4K60: HEVC p5 HQ reads **20–33 %** encoder and ~61 fps; H.264 reads **37–46 %** and
  60 fps, 12.9 ms `[M]`. HEVC is the cheaper codec on this ASIC; the model's 39 % is the H.264 case.
- Two outputs at 4K are not two independent ASICs. Whether two 4K sessions each hold 60 fps is
  **unmeasured** and is an open question (§8). The measured two-session case is 2×1440p.

### 3.4 CPU outside the render thread

| Work | 1080p | 1440p | 4K | Where | Tag |
|---|---:|---:|---:|---|---|
| Video-processor BGRA→NV12, per encoder | ~0.02 | ~0.04 | ~0.08 | encoder thread | `[E]` |
| Software encoder BGRA→NV12 | 2–3 | ~4–6 | 8–12 | output thread | `[E]` |
| x264 encode, 1080p60 / 4K60 | separate process; heavy | | | output thread / FFmpeg | `[M]` `[E]` |
| Link JPEG encode | 1–3 | 2–5 | 6–12 | worker pool | `[E]` |
| Browser PNG/WebP decode + BGRA | **9.68** | **17.22** | **38.88** | capture thread (one core) | `[M]` |
| Browser RGBA→BGRA swap add-on | 0.20 | 0.35 | 0.82 | capture thread | `[M]` |
| Link JPEG **decode** (receive) | 7.92 | 14.05 | ~31.6 | Link worker | `[M]` / `[E]` |
| MF media, HW decode staging + upload | 0.9 | 1.4 | 3.5 | media thread + render | `[E]` |
| Nested scene, 4-item CPU compose | 4.1–6.5 | 7–12 | 16–26 | **render thread** | `[M]` / `[E]` |
| OBS plugin source (read-back + TCP + upload) | 2.7 | 4.5 | 10.5 | host + render | `[E]` |
| Text re-render with a 3 px outline | 6.29 (at 640 px wrap) | | | render thread, on change | `[M]` |

The browser, nested-scene and OBS-plugin rows are the ones that can cost a core or a frame on their
own. Everything else in this table is amortised noise next to them.

### 3.5 What is not in this budget

HDR tone-map (est. 0.2–0.5 ms at 1440p, unmeasured), audio, the muxer, the UI thread, the game, DWM,
WGC's producer-side cost, the Link network path, and the encoder's own engine time. The harness is
one GPU, one machine, D3D12 only.

---

## 4. Ranked actions

Ranking rule: **expected value = (measured saving × how many users hit it) ÷ (risk × effort)**, with a
hard preference for changes that cannot move a pixel. The order below is the order to build them in,
not a menu.

**Reading the saving columns.** Three figures are 1080p / 1440p / 4K. A single figure or a range with
no resolution split applies at **every** canvas size — those costs are canvas-independent (the preview
read-back is sized by the preview width, the aux poll by the submission, the bind cache by the layer
count). Percentages are of a 60 fps frame unless the cell says otherwise; at 144 fps multiply by 2.4
(16.67 ÷ 6.94).

### 4.1 P0 — 1.1.4. Small, measured, picture-neutral, or the thing that makes them provable

| # | Change | Saving (1080p / 1440p / 4K) | % of 60 fps | Effort | Risk | Source |
|---|---|---|---:|---|---|---|
| **P0-1** | **Instrument first.** Add the two missing `timestamp_writes` around the NV12 **output** conversion, and counters for read-backs/frame, bytes/frame and GPU copies/frame. | 0 (timings off) | 0 | S | low | GPU-COST-AUDIT §5.9, §8.2; CATALOG rank 20 |
| **P0-2** | **Preview on the window device by default** (`gpu_preview`), with a per-machine fallback when the window device ≠ compositor device. | **0.30–0.35 ms per preview frame, all sizes** (3.7 MB read-back + egui upload) | 1.8–2.1 | S | medium | GPU-COST-AUDIT §5.1 |
| **P0-3** | **Auxiliary previews: no blocking `poll(Wait)`; compose at the thumbnail's scale; read back in one memcpy.** | 0.30–0.60 ms with a projector; ~0.05–0.10 with multiview | 1.8–3.6 | M | low | GPU-COST-AUDIT §5.4; MICRO M7 |
| **P0-4** | **Link JPEG at the receiver's geometry**, not the canvas (already scales for other codecs). | 0.25 / 0.30 / 0.85 ms + most of the JPEG CPU (1–3 / 6–12 ms) | 1.5 / 1.8 / 5.1 | S | low | GPU-COST-AUDIT §5.5 |
| **P0-5** | **Software encoders read back NV12 (1.5 B/px), not BGRA (4 B/px)**: let the software-output path take the compositor's existing NV12 conversion and hand FFmpeg NV12. | **0.37 / 0.67 / 1.57 ms render**; copy engine −0.98 / −1.45 / −3.30 ms; −5.2 / −9.2 / −20.7 MB/frame | 2.2 / 4.0 / 9.4 | M | low | GPU-COST-AUDIT §5.2, §8.7 |
| **P0-6** | **Offscreen live filtered layers must not defeat the memo** (M6): keep culling for ChromaKey/Colour/LUT/Matte; only `Scroll` may paint outside its box. | up to the **whole tick**: ~0.7 ms at 1080p, ~1.1–1.8 at 1440p, ~2.6–3.5 at 4K (compose + read-back) in that scene | 4–11 (1080p/1440p), ~16–21 (4K) | S | low | MICRO §7.1 M6 |
| **P0-7** | **Lanczos: hoist the separable weights and branch once on the uniform** (M1). | 0.1–0.3 ms per 1440p full-canvas Lanczos layer `[E]`; scales by area (≈0.05–0.15 at 1080p, ≈0.2–0.7 at 4K) | 0.6–1.8 | S | none (bit-exact) | MICRO §7.1 M1 |
| **P0-8** | **Bind-group cache: keep `layer_binds` two frames** (M2), plus cache the NV12-source bind group (M4) and single-memcpy the aux read (M7). | 10–30 µs `[E]` | ~0.1 | S | low | MICRO §7.1 M2/M4/M7 |

Detail and gates:

- **P0-1** is first because every later claim in this plan is a delta that nobody can currently prove.
  `yuv_ms` is `NaN` in the audit for exactly this reason: the output conversion is never timestamped.
  Gate: the new rows match a PIX/RenderDoc capture on the 10-layer scene; timings off adds nothing.
- **P0-2** is a *runtime* default, not a blanket one: when `share_window_device` succeeds (the preview
  window and the compositor share one D3D12 device), the preview is a texture egui samples
  (`window_preview`, `gpu.rs:406`); otherwise keep the read-back. The setting is flagged experimental
  and "takes effect on restart" today; make the fallback automatic and log which path was taken. Gate:
  A/B the engine harness with the preview on/off at each preview rate (60/30 fps) on both paths; the
  picture must be PSNR ≥ 45 against the read-back preview (different downscale allowed, not byte
  equality); no regression in the memo/idle tests; if the device is shared but the window is occluded,
  the frame clock must not stall (this is the P3-3 waitable-swapchain item's territory — do not let it
  block the default).
- **P0-3** has two independent parts: (a) remove the synchronous poll and pipeline the aux picture like
  the program picture (or map one frame late), (b) compose the aux picture at its own target size
  instead of canvas-then-downscale. (b) is small at 360×203 and 800×600, but it is what turns the
  projector from "full 4K compose" into "800×600 compose". Gate: the existing
  `auxiliary_preview_matches_the_cpu_preview` and `an_auxiliary_compose_leaves_the_pipelined_frame_alone`
  must pass; projector/multiview p95 in the engine harness must drop or stay flat; no extra submit per
  frame.
- **P0-4** is a geometry choice in the sender (`lib.rs:3021` asks for JFIF NV12 at the canvas size).
  `set_nv12_jfif` already exists. Gate: decoded JPEG at the receiver's size matches the current
  canvas-size JPEG downscaled, PSNR ≥ 45; no Link wire-format change; the "exact size" fast path stays.
- **P0-5** is the biggest P0. `takes_nv12` currently requires a hardware pixel format; libx264/x265 are
  not. The GPU NV12 conversion, the two-plane read-back and the FFmpeg NV12 input all exist and are
  byte-tested (`nv12_same_size_output_is_byte_identical`, `nv12_matches_a_reference_conversion`). Gate:
  the GPU NV12 vs the frozen CPU converter at ≤ 3 LSB per channel (existing tolerance); decoded output
  at the same CQP within noise of the BGRA path; frame counts match (`record_e2e`); if the conversion
  is not available (CPU renderer), fall back to today's path. This is the change that takes a 4K
  software recording from 15.1 % of a 60 fps frame to ~9.4 % and an output thread from 8–12 ms of colour
  conversion to zero.
- **P0-6** is a one-line predicate (`layer_contributes`) with a real payoff in a plausible scene: a
  webcam or browser layer dragged off-canvas changes its frame every tick, so the memo never hits and
  the whole scene is composed and read back with nothing visible changing. Gate:
  `cull_layers_keeps_exactly_what_can_paint` plus a new "offscreen live filtered layer memoises" test.
- **P0-7** is bit-exact by construction (same expression per tap, just hoisted). Gate: byte equality
  against the current build on a fixed input, and keep `bicubic_and_lanczos_are_sharper_than_bilinear`.

### 4.2 P1 — 1.2. The topology work that removes the remaining copies

| # | Change | Saving | % of 60 fps (or note) | Effort | Risk | Source |
|---|---|---|---:|---|---|---|
| **P1-1** | **One shared NV12 picture per geometry, read by every in-process encoder** (slot + fence ordering; keep the per-encoder copy into its registered surface). | 3.0 GB/s at 1080p, 5.3 GB/s at 1440p of VRAM traffic with 3 encoders `[E]` (~6.7 GB/s at 4K `[E]`); one VP blit removed per extra encoder (~0.1–0.2 ms encoder-thread at 4K `[E]`) | ~0 render-thread; the win is GPU contention and heat | M | medium | OBS-GPU-CATALOG §9 rank 1, §4.4, §5.2; TEXTURE-FIRST §4 |
| **P1-2** | **Low GPU mode, PR 1** (settings, caps, adaptive, budget readout) **+ PR 2** (`qres` live default). | the mode's own caps: preview 30/640 (vs user), multiview not opened, projector 10/s, hidden grace 3 s; `qres` is +7 % encoder throughput measured | 0–10 depending on what the user had on | M | low | LOW-GPU-MODE §3, §6, §8 |
| **P1-3** | **Browser: pause when not visible, down-rate to the layer's need, shrink to the display size.** | 4.8 / 8.6 / 19.4 ms per canvas frame at 60→30 (half of 9.68 / 17.22 / 38.88); all of it when paused | 0.6 / 1.0 / 2.3 **cores on the source thread**, not render ms | S / H (GPU surface) | low (pause) | SOURCE-GPU-COST §9.1, §5; SCHEDULING §5 |
| **P1-4** | **Media decode to a shared texture** (D3D11VA/MF decoded texture → VP → shared ring, the Link decoder's existing pattern). | 0.9 / 1.4 / 3.5 ms CPU per frame, of which 0.25 / 0.4 / 1.0 is the render-thread upload; 6.2 / 11 / 25 MB of NV12 no longer crosses PCIe twice | 1.5 / 2.4 / 6 (render-thread part) | M–L | high (colour/range parity) | SOURCE-GPU-COST §9.3; OBS-GPU-CATALOG §9 rank 10 |
| **P1-5** | **Texture-first stage 1** (canvas ring, `tex` payload, auxiliary own canvas, identity fix). | **0 ms by construction** — every read-back must stay byte-identical. It is the enabler for P2-2/P2-3 and for stage 2. Costs 33 / 59 / 133 MB of VRAM for the ring. | 0 | L | medium–high | TEXTURE-FIRST-STAGE1 §4, §7 |
| **P1-6** | **Scaled NV12: two 8-bit planes instead of an `Rgba8` intermediate.** | one draw and 11 / 22 / 33 MB of VRAM per scaled geometry; shader P4 ~20–30 % of the scaled conversion `[E]` | 0.1–0.2 | M | low | GPU-COST-AUDIT §5.7; MICRO P4 |

Notes:

- **P1-1** is the largest remaining GPU-bandwidth item and the only one that is not on the render
  thread. It matters when a game shares the card and when three outputs run; it will not move the
  frame-time harness. Do it after P0-5, because P0-5 creates the first NV12 consumer and proves the
  colour path. Gate: bit-exact (or documented ≤ 1 LSB) NV12 against the VP blit over 200 frames;
  throughput ±3 %; a live session switch without teardown (`reconfigure_plan`); a starvation test where
  a slow encoder must not stall the compositor.
- **P1-2** is preview-only by contract. Nothing in it may touch `program_bgra`, `takes_nv12`,
  `needs_bgra`, encoder requests or output configs. `qres` is a code default for everyone, not a mode
  switch. Gate: toggling the mode during a live stream does not reconnect; the preview visibly caps;
  no output frame lost; the stats dock shows the budget.
- **P1-3**'s pause half is mostly done already (screencast stops after 1 s unpolled, source dropped
  after 10 s). The remaining work is the down-rate for a *visible* source and the "shrink to display
  size" action. Do not lower a program source's capture rate automatically — it changes motion.
- **P1-4** is the one place Ferrous can beat OBS's decoder instead of matching it, and the pieces
  exist (`SharedFrame`, the shared ring with a fence, the working NV12→BGRA VP blit in the Link
  decoder). Gate: colour/range parity against software decode on SDR, HLG and HDR clips; seek/flush;
  fall back to today's path when the decoder refuses.
- **P1-5** ships for what it unblocks. It is not on the critical path for any measured P0 win: the
  preview default, Link JPEG, aux and software-NV12 changes all work on today's frame type. That is
  the reason it is not in 1.1.4.

### 4.3 P2 — 1.2.x / 1.3. The structural paths that change the picture

| # | Change | Saving | % of 60 fps (or note) | Effort | Risk | Source |
|---|---|---|---:|---|---|---|
| **P2-1** | **GPU transitions** (Fade/FadeToColor/Slide/Wipe; Stinger/Matte stay CPU) on top of stage 1. | measured 1.636 ms blend + 2.33 ms read-back = **3.97 ms at 1440p**, plus the upload and encoder recompose; est. 2–6 ms at 1080p, 8–20 at 4K | 12–36 / 24 / 48–120 | M | medium | OBS-GPU-CATALOG §9 rank 4; TEXTURE-FIRST §3.5; LOW-GPU §3.6 |
| **P2-2** | **Nested scenes as textures** (stage 5): compose the child into a private texture at the bounded size; the parent samples it. | measured 4.1–6.5 ms CPU compose (1080p 4-item) + 0.6 ms upload; 7–12 + 1.1 at 1440p; 16–26 + 2.5 at 4K — **on frames where the child changes only** | 28–43 / 49–79 / 111–171 | L | high (alpha/premultiply) | SOURCE-GPU-COST §9.2; CATALOG §9 rank 5 |
| **P2-3** | **Texture-first stage 2**: preview/projector/multiview/vcam read the frame's texture; multiview composes at thumbnail size; projector is a viewport blit. | removes the remaining preview read-back, the multiview full-canvas compose and the vcam's 2–4 ms CPU conversion | 1–3 + spikes | M–L | medium | TEXTURE-FIRST §3.1–3.4, §5 stage 2 |
| **P2-4** | **Extra submits folded into one encoder** (M3) and **all requested NV12 geometries in one submit/wait** (M5). | 1–2 fewer submits (0.05–0.1 ms each) and 0.1–0.3 ms of the 2.43 ms multi-geometry path | 0.3–0.6 / 5–12 % of the 2.43 ms path | M | low | MICRO §7.1 M3/M5 |
| **P2-5** | **Clear elision** (M11): skip the canvas clear when the bottom drawn layer provably covers the canvas opaquely (1:1, no crop, opacity 1, `Normal`, opaque source). | one 8.3 / 14.7 / 33.2 MB fill: ~10–25 µs `[E]` = 0.5–1.5 % of the reference frame, 6–15 % of the GPU-only compose | 0.06–0.15 | M | medium — needs a *cheap* opacity signal (a per-frame alpha scan would cost more than the clear) and must keep one real `Clear` before the first `Load` | MICRO §7.1 M11 |

Notes:

- **P2-1** does not need the NV12 pool or stage 2: with the canvas ring (stage 1), the outgoing and
  incoming scenes compose into two slots, a blend pass writes a third, and `feed_encoders` copies the
  blended canvas exactly as it copies the program canvas today. Gate: frame-by-frame PSNR/SSIM against
  the CPU blend at five progress points (≥ 45 dB / 0.998 for Fade); the wipe luma map's reveal order
  compared as a binary mask, not PSNR; a recording during a transition shows no one-frame offset or
  double blend.
- **P2-2** is ranked last among the structural items because the alpha convention differs between the
  GPU canvas (`SrcAlpha`/`OneMinusSrcAlpha` with an additive alpha channel) and the CPU transparent
  compositor. Gate: PSNR ≥ 50 / SSIM ≥ 0.995 for single-item cases, soft edges sampled against the CPU
  reference, a depth-4 and a cycle test, and textures returning to the pool.
- **P2-3** and **P2-1/P2-2** share stage 1; they do not depend on each other.

### 4.4 P3 — later, or only with a measurement. Do not change these blindly.

| # | Change | Saving | Effort | Risk | Source |
|---|---|---|---:|---|---|
| **P3-1** | **Log HAGS state and the granted GPU scheduling class**; report the class actually granted, not "limited (not administrator)" inferred from elevation. | 0 (diagnostic) | S | low | SCHEDULING §2.3, §6.3 |
| **P3-2** | **GPU class policy**: HIGH when HAGS is on, HIGH when unsure, REALTIME only with a measured lag problem and HAGS off. | unmeasured; only under contention | S | medium (OBS moved away from REALTIME with HAGS for a reason) | SCHEDULING §2.5; OBS-D3D11, OBS-2912 |
| **P3-3** | **Preview present gating** (waitable DXGI swapchain, or skip present if the compositor is behind). | latency, not throughput: one occluded window currently stalls the whole frame clock | M | low–medium | OBS-GPU-CATALOG §9 rank 2; SCHEDULING §1.2 |
| **P3-4** | **Per-source cross-adapter WGC decision**: one source on another GPU must not downgrade every WGC source to the CPU path for 500 ms. | restores the GPU path for same-adapter sources: 1.7 / 2.6 / 6.4 ms read-back + 0.6 / 1.1 / 2.5 upload per affected source `[E]` | M | low | SOURCE-GPU-COST §9.9 |
| **P3-5** | **WGC `MinUpdateInterval` + dirty regions on 24H2+** (feature-detected). | dropped callbacks on a 144 Hz display with a 60 fps canvas; dirty regions for static windows | S | low | SCHEDULING §4.2, §6.3 |
| **P3-6** | **`IDXGIDevice::SetGPUThreadPriority`** as an A/B, never a default. | unmeasured; Microsoft warns about misuse | S | medium | SCHEDULING §2.3, §6.3 |
| **P3-7** | Encoder session budget ("n of 12"), pin encoder surfaces, 16 px scale shortcut, scaled capture blit, deinterlace, P010. | small or feature-shaped | S–M each | low (P010 H) | CATALOG §9 ranks 13/15/12/16/18/19 |

**"Do not change blindly" — the rule for this tier.** HAGS, Game Mode, MPO, VRR, MMCSS `GPU Priority`,
the process/GPU scheduling class, administrator rights, `SystemResponsiveness`, global timer
resolution, VBS/memory integrity, and the NVIDIA power mode are **machine- and driver-specific
diagnostics**, not defaults. OBS's own KB says HAGS "may cause performance issues" while NVIDIA's
guide recommends it; OBS changed its GPU-priority policy because REALTIME caused freezes with HAGS.
Every one of these gets an A/B protocol (SCHEDULING §7.6), a recorded machine/driver/build, and a
revert. The only thing that ships unconditionally from this tier is the *diagnostic* (P3-1) and the
per-source adapter fix (P3-4), which is a correctness bug rather than a tuning knob.

### 4.5 The order, in one list

1. P0-1 instrumentation
2. P0-2 preview default
3. P0-4 Link JPEG geometry
4. P0-3 auxiliary previews
5. P0-5 software NV12
6. P0-6/P0-7/P0-8 micro-wins
7. P1-1 shared NV12 encoders
8. P1-2 Low GPU mode + `qres`
9. P1-3 browser policy
10. P1-4 media shared texture
11. P1-5 texture-first stage 1
12. P2-2 nested scenes / P2-3 stage 2 / P2-1 GPU transitions (any order after stage 1; nested last); P2-4/P2-5 whenever the renderer is open
13. P3-1/P3-4 diagnostics and cross-adapter; the rest only with evidence

---

## 5. Low GPU mode

The concrete preset from LOW-GPU-MODE, restated so this document is self-contained. **Off is the
default**; nothing changes for existing profiles. The mode is stored at the top level of `Settings`,
not in `VideoSettings`, because `apply_settings` restarts the render thread (and refuses changes while
live) when `video` differs. A preview policy must apply live.

### 5.1 Caps

| Area | Off (today) | Low | Balanced | Quality | Touches output? |
|---|---|---|---|---|---|
| Program preview rate | user / UI rate; 30 when inactive | **30 fps**; 10 inactive | **60 fps**; 15 inactive | user; 30 inactive | No |
| Program preview width | dock width, to 64 px | **640 px max** (480 inactive) | **960 px** (640 inactive) | dock width | No |
| Vertical preview width | dock ÷ detail | **360 px** | **480 px** | dock width | No |
| Multiview | 10/s, 360 px, all scenes warmed | not opened by the mode; 2/s, 240 px if opened | 5/s, 300 px | 10/s, 360 px | No |
| Source projector | 30/s at item size | **10/s** | 20/s | 30/s | No |
| Hidden sources | stop after 10 s | **3 s** | 5 s | 10 s | Indirect (audio follows the existing pause rule) |
| Multiview warms offscreen scenes | yes | **no** | no | yes | No |
| Per-source capture fps | user / automatic | unchanged | unchanged | unchanged | **Yes — never auto-lowered** |

Encoder suggestion (explicit action only, with a diff; never applied by the mode): **P3 (Low) or P5
(Balanced/Quality), HQ, `qres`, 2 B-frames, look-ahead off, temporal AQ off, spatial AQ on, CBR, 8-bit
NV12**. Rate control and bitrate are never changed.

### 5.2 Budget table (3D ms per rendered frame / ASIC %)

Cell format `3D ms (3D % of frame) / ASIC %`. Budget 33.33 / 16.67 / 6.94 ms. ● comfortable,
◐ tight, ○ over. This is the mode's own model (`[E]`), not the audit's measured table; the 4K column
is extrapolated by pixel area.

**Low**

| | 30 fps | 60 fps | 144 fps |
|---|---|---|---|
| 1080p | 1.0 (3.0 %) / 2 % ● | 1.0 (6.0 %) / 4 % ● | 1.0 (14.4 %) / 10 % ● |
| 1440p | 1.7 (5.1 %) / 3 % ● | 1.7 (10.2 %) / 7 % ● | 1.7 (24.5 %) / 16 % ◐ |
| 4K | 3.3 (9.9 %) / 8 % ● | 3.3 (19.8 %) / 15 % ◐ | 3.3 (47.6 %) / 37 % ○ |

**Balanced**

| | 30 fps | 60 fps | 144 fps |
|---|---|---|---|
| 1080p | 1.2 (3.5 %) / 4 % ● | 1.2 (6.9 %) / 9 % ● | 1.2 (16.6 %) / 22 % ◐ |
| 1440p | 1.9 (5.6 %) / 8 % ● | 1.9 (11.2 %) / 16 % ● | 1.9 (26.9 %) / 38 % ○ |
| 4K | 3.6 (10.7 %) / 18 % ◐ | 3.6 (21.5 %) / 35 % ○ | 3.6 (51.6 %) / 84 % ○ |

**Quality**

| | 30 fps | 60 fps | 144 fps |
|---|---|---|---|
| 1080p | 1.6 (4.8 %) / 5 % ● | 1.6 (9.6 %) / 10 % ● | 1.6 (23.1 %) / 24 % ◐ |
| 1440p | 2.6 (7.8 %) / 9 % ● | 2.6 (15.6 %) / 17 % ● | 2.6 (37.5 %) / 41 % ○ |
| 4K | 5.1 (15.3 %) / 19 % ◐ | 5.1 (30.6 %) / 39 % ○ | 5.1 (73.5 %) / 94 % ○ |

Read it honestly: **1080p/1440p at 60 are the comfortable zone** (Low and Balanced leave 89–94 % of the
frame to the game). **144 fps changes the verdict quickly**; Low is the only mode plausible at
1440p144. **4K144 is out of reach** (48 % of the frame, 177 fps capacity = 1.23×) and the UI should say
so rather than hide it. Balanced and Quality differ more in 3D than in ASIC: the lever is
preview/projector/read-back work, not the preset. Do not sell "P3 saves your game" as the main win.

### 5.3 Adaptive policy

Signals: the existing 1 Hz `EngineStatus` — `render_ms`, `max_frame_ms`, `gpu_wait_ms`,
`lagged_frames`, `fps`; optionally `gpu_ms` to separate GPU-late from CPU-late. **Do not** use encoder
speed to trigger preview cuts.

```
budget_ms = 1000 / video.fps
over = render_ms > 0.80 * budget
    || max_frame_ms > 1.50 * budget
    || gpu_wait_ms > 0.25 * budget
    || fps < target_fps - 2
    || lagged_delta >= 2
```

- Two consecutive over samples before stepping down; 0→1 after 2, 1→2 after 3 more.
- Recover 2→1 after 30 s with `render_ms < 0.50 * budget` and no misses; 1→0 after another 30 s. At
  most one step per 30 s. Degrade faster than recover; reset on a mode change.
- Never turn the preview off: the floor is 15 fps at 480 px.
- If level 2 is still over, stop and name the remaining cost (top source / encoder / transition /
  nested scene).
- **Never** auto-reduce: bitrate, rate control, preset, tuning, multipass, look-ahead, AQ, B-frames,
  codec, GOP, output/canvas resolution or fps, HDR tone-map, capture format, browser raster size, any
  output-affecting filter, transition kind/duration, Link settings. Preset/tuning/size/GOP changes are
  structural (`NeedsReinit`) and cannot be applied live anyway.

### 5.4 Calibration note

LOW-GPU-MODE was written before GPU-COST-AUDIT existed (it says so in its own header) and its stage
model uses the **synchronous** read-back numbers (1.58 / 2.33 / 5.24 ms) and OBS-WINS' 0.168 ms
compose. Its totals are therefore conservative. The caps and the adaptive policy are unaffected (they
are preview-only), but the "Estimate at 1440p60" line in the UI should be recomputed from the pipelined
numbers in §3 before it is shown to users. Do not ship the model's 4K numbers as measurements.

---

## 6. Implementation sequence

### 6.1 1.1.4 — the patch release

Ship: **P0-1 … P0-8**, in the order listed. Every one is either picture-neutral or a default with a
runtime fallback. Nothing here requires the frame representation to change.

| Item | Renderer change? | Depends on |
|---|---|---|
| P0-1 timestamps + counters | yes, 2 lines + a stats field | — |
| P0-2 preview default | no (setting + app wiring; `window_preview` exists) | — |
| P0-4 Link JPEG geometry | no (sender/engine chooses the geometry; `set_nv12_jfif` exists) | — |
| P0-3 aux previews | yes (`gpu.rs` aux path) | — |
| P0-5 software NV12 | no (output/engine: `takes_nv12`, `needs_bgra`, FFmpeg input) | P0-1 (to prove it) |
| P0-6 filtered offscreen memo | yes, one predicate | — |
| P0-7 Lanczos hoist | yes, shader | — |
| P0-8 bind cache | yes, one lifetime constant | — |

Acceptance: the engine harness (`gpu_frame_cost`) shows the preview delta removed at every resolution
and preview rate; the software rows lose the BGRA read-back (counters `bgra_per_100` → 0, `nv12_per_100`
→ 100) and the output thread loses the colour conversion; `render_bench` and the aux/NV12 benches are
within noise with the numbers attached; every existing parity test passes byte-identically where the
change claims to be exact.

### 6.2 1.2 — the topology release

Ship: **P1-1 … P1-6**. These change what the encoder consumes and what the window draws; each needs
its quality gate, and each is independently revertible.

| Item | Renderer change? | Depends on | Why here |
|---|---|---|---|
| P1-1 shared NV12 encoders | yes + `ferrous-nvenc` | P0-5 (first NV12 consumer) | largest bandwidth item; changes colour pipeline |
| P1-2 Low GPU mode | no (settings/app/engine setters) | — | policy; can ship any time |
| P1-3 browser | no (capture config) | — | product-level, independent |
| P1-4 media shared texture | yes (capture) | — | needs the Link decoder pattern |
| P1-5 texture-first stage 1 | yes (core + render) | — | neutral; unblocks P2 |
| P1-6 scaled NV12 planes | yes (render) | — | VRAM/draw only |

Do P1-1 before P2-1/P2-2 so the encoder fan-out is settled; do P1-5 before P2-1/P2-2/P2-3 because
they need the ring. P1-2/P1-3/P1-4 are independent of everything else and can be parallelised.

### 6.3 1.3 and later

P2-1 (GPU transitions), P2-3 (stage 2), P2-2 (nested scenes), P2-4/P2-5 (submit batching, clear
elision), then the P3 diagnostics. GPU transitions and stage 2 are the same purchase as stage 1; nested
scenes are last because they are the only one where a mistake is a visible alpha bug that a PSNR test
on an opaque scene will not catch.

### 6.4 What can be done with no renderer change at all

Preview default, Link JPEG geometry, software NV12, Low GPU mode (both PRs, with the `qres` default),
browser pause/down-rate, HAGS/class logging, the per-source cross-adapter decision, the encoder session
budget. That is **eight of the ranked items, including three of the five that matter most.**
**The smallest changes that remove the biggest measured costs do not need the texture-first work.**

---

## 7. What not to do

### 7.1 OBS weaknesses not to copy

1. **Always-composite every tick.** OBS never idles; Ferrous's memo + `main_idle` is its best asset.
2. **Per-cell multiview** that renders every scene every frame and marks them "showing".
3. **Studio Mode's full-resolution program + live preview pair** (and the scene duplication to get it).
4. **Per-output scene mixes** for different sizes — Ferrous has one canvas and a geometry-keyed NV12
   conversion; keep it.
5. **Media hardware decode that reads back to system memory** — go the other way with `src_nv12` and a
   shared texture.
6. **Browser sources at canvas FPS that stay alive when hidden.**
7. **Projectors that re-render a scene or source** at display rate instead of a viewport blit.
8. **HDR by default** (RGBA16F canvas, tone map, 10-bit encode) without its own budget.
9. **The full-quality encoder ladder by default** (P7/UHQ/full-res multipass/4 B-frames/look-ahead) —
   measured to cost 13 % throughput for ~0.03 % SSIM.
10. **Item render targets for crop and scale filters** — Ferrous gets these in the layer shader; adding
    targets to "match OBS" is a regression.
11. **`SetMaximumFrameLatency(16)`-style workarounds** for a present model Ferrous does not have.
12. **A 10-texture pool that still copies per encoder** — take the pool and the swap, skip the copy.

### 7.2 Settings not to change blindly

HAGS, Game Mode, Game DVR, MPO, VRR, "Optimizations for windowed games", the NVIDIA power mode, the
Windows GPU preference, the driver branch, the process/GPU scheduling class, administrator rights,
`SystemResponsiveness`, timer-resolution tools, VBS/memory integrity. Each is a per-machine A/B with a
recorded build and driver (SCHEDULING §7.6, §8.2–8.3). Two specifics:

- **Do not set MMCSS `GPU Priority`.** Microsoft documents it as unused; the test host already has the
  value (8) that guides tell people to set. It is a no-op.
- **Do not force REALTIME.** OBS stopped doing it when HAGS is on because it caused freezes; Ferrous
  currently stops at HIGH and never tries REALTIME, which is the safe place to be.

Also do not change without a quality test: the NV12 scaler kernel (triangle, chosen for bit-exactness
with the CPU converter), the sRGB-off/gamma-space blending (matches the CPU compositor), the encoder
preset ladder (re-run `stream_settings` on real footage first), and the transition kinds (creative
output, warned about but never changed automatically).

### 7.3 Metrics not to trust

- **Task Manager's headline "GPU %"** — it is the busiest engine, not an average and not the SM.
- **PDH `3D` as "how much of the GPU"** — it is queue-occupied time; 99 % there coexists with 5–7 %
  NVML SM on the same run.
- **NVML `utilization.gpu` as capacity** — it says a kernel ran, not how much work remains.
- **1 Hz counters for frame-level questions** — a 16.7 ms miss is invisible; use PresentMon/WPR.
- **`enc%` compared across codecs or instance layouts** — the 4K H.264 run reads 78 % aggregate
  `VideoEncode` while NVML reads 37–46 %; do not compare rows without checking the instance count.
- **The synchronous read-back numbers as steady-state** — they overstate the pipelined thread cost by
  up to 2.7×; and the pipelined numbers understate the copy-engine work by the same factor.
- **fps as evidence of a rendering win** — Ferrous is already 3–5× real time on encode; most wins are
  contention and latency wins that fps cannot see.
- **The 13–21 % figures as SM** — see §2.2.
- **`gpu_wait_ms` as the whole stall story** — it is ~0.001 ms in the program path, but the aux path
  blocks on `poll(Wait)` and that wait is not in the counter.

---

## 8. Open questions and unverified claims

Each of these is a contradiction or a gap in the source set; none is resolved by averaging.

1. **NV12 output conversion is not timestamped.** Every `yuv_ms` in the audit is `NaN`, so the split
   between the Y pass, the UV pass, the plane copies and the map is inferred from bytes. **Settles
   with:** P0-1's two `timestamp_writes`; re-run `gpu_cost_bench` and publish the per-pass numbers.
2. **Read-back: 0.585 vs 1.58 ms at 1080p.** Both measured, different probes (§2.4). This plan treats
   the first as thread cost and the second as copy-engine cost. **Settles with:** a probe that reports
   both the incremental wall and the copy-engine busy time (fence-to-fence on the copy queue) in one
   run. Until then, every older doc's read-back-dependent estimate is conservative for steady state and
   correct for spikes.
3. **Nested scenes: 16.4 / 8.7 ms vs 4.1–6.5 ms.** OBS-WINS' numbers are a CPU replay that includes the
   parent's background fill and parent draw on the CPU; the engine draws the parent on the GPU. The
   incremental cost of a bounded single-item nest at 1080p is closer to 0.4–1.5 ms compose + 0.6 ms
   upload. **The Low GPU warning "nested scene 8.69 ms, will miss 60 fps" overstates the bounded case
   by roughly an order of magnitude.** **Settles with:** an engine-level measurement (not a replay) of
   a one-item bounded nest, a four-item nest and a static nest, at 1080p/1440p/4K.
4. **ASIC at 60 fps: "4–10 %" (STREAM-PATH) vs 17 % at 1440p / 39 % at 4K (LOW-GPU model).** STREAM-PATH's
   sentence is a 1080p statement (capacity 302 fps, 50 % at capacity → 10 % at 60). The model is
   consistent and more careful. **The 4K capacity (74 fps) is extrapolated by pixel area, not
   measured.** **Settles with:** an in-process `stream_settings` run at 4K for P5 and P5+qres.
5. **Two simultaneous 4K NVENC sessions.** The model says 78 % ASIC for two outputs at 4K60 and > 100 %
   at 4K144. Whether two 4K sessions each hold 60 fps is unmeasured; the only measured two-session case
   is 2×1440p60 (33–39 %, both 60 fps). **Settles with:** a two-session 4K test, same harness.
6. **Preview: 0.71–0.75 ms (engine), 0.146 ms (`preview_rgba(360)` CPU), 0.51 ms (pass + read-back).**
   These measure different things (whole frame with preview / CPU downscale / GPU pass + read-back) and
   at different preview widths and cadences. **Settles with:** a preview-on/off A/B in the engine
   harness at 60/30/15 fps and 1280/960/640 px, reporting the incremental cost per preview frame.
7. **Aux poll cost is only visible at p95.** The program path's `gpu_wait_ms` is ~0.001 ms, but the aux
   path calls `poll(Wait)` synchronously and the 4K x264 + projector row reaches 11.5 ms p95. That tail
   is confounded with two saturated x264 encodes. **Settles with:** a projector-only A/B and an
   instrumented timer around the aux poll.
8. **VRAM has no usable counter.** PDH `\GPU Process Memory(*)\Dedicated Usage` read 176.7–177.2 MB for
   every resolution and phase, which does not track the canvas allocations; all VRAM figures are
   arithmetic from allocation sites. **Settles with:** `IDXGIAdapter3::QueryVideoMemoryInfo`
   (process budget/usage) per phase, or an NVML device-memory trace. Needed before stage 1's 4×4K
   canvas ring (133 MB) ships.
9. **All RENDERER-MICRO-AUDIT numbers are estimates.** Its harness would not build that day
   (`tract-linalg` build script). M1's "0.1–0.3 ms per 1440p Lanczos layer" and M11's "10–25 µs" are
   arithmetic, not measurements. **Settles with:** the `perf_obs`/`perf_obs_after` rows it names.
10. **Projector: 0.828 ms (audit) vs 0.851 ms (OBS-WINS).** Same operation, different harness runs;
    within noise. Not worth reconciling.
11. **`gpu_nv12` for AMD/Intel hardware encoders is an inference.** The FFmpeg path reads back NV12 for
    them; the cost should resemble the in-process path plus an AMF/QSV blit, but there is no AMD/Intel
    measurement in the set.
12. **Browser cost is a synthetic page.** 9.68 / 17.22 / 38.88 ms is a detailed gradient+grain page;
    flat/text pages are much cheaper, photo pages close. Chromium's own GPU/CPU processes are not in
    the number (`BrowserSource::pids()` returns only the launcher).
13. **Cross-adapter / hybrid laptops are unverified.** The LUID mismatch → `set_gpu_capture(false)` for
    the whole session is read from code, not measured on Optimus hardware.
14. **WGC callback rate is machine/build dependent.** Display-refresh delivery was observed on the
    target; it changed in 24H2. Measure `FrameArrived` per build before relying on `MinUpdateInterval`.
15. **HDR tone-map cost is unmeasured** (0.2–0.5 ms est. at 1440p). The machine has an HDR display, so
    any live WGC source here takes the 16F + tone-map path; no WGC probe was run.
16. **The texture-first ring's slot count (4) is a guess.** Stage 1's plan sizes it for "memo slot +
    compose slot + auxiliary slot", which is 3; 4 gives slack. Starvation shows up as
    `fallbacks > 0`, not as an error. **Settles with:** the stage-1 10 000-frame test.

---

## Appendix A — provenance of every number quoted

| Claim | Value | Tag | Source |
|---|---|---:|---|
| 10-layer composite, GPU pass | 0.028 / 0.036 / 0.126 ms | M | GPU-COST-AUDIT §2 |
| Engine scene composite (10 layers) | 0.017 / 0.026 / 0.051 ms | M | GPU-COST-AUDIT §3.1 |
| BGRA read-back, pipelined | 0.585 / 1.079 / 2.519 ms | M | GPU-COST-AUDIT §2 |
| BGRA read-back, synchronous | 1.58 / 2.33 / 5.24 ms | M/E | STREAM-PATH §4.1; SOURCE §3.2 |
| CPU upload (write_texture) | 1.3 / 2.3 / 5.1 ms | M | GPU-COST-AUDIT §2, §5.3 |
| Preview frame, whole | 0.71 / 0.75 / 0.72 ms | M | GPU-COST-AUDIT §3.1 |
| Preview avoidable | ~0.30–0.35 ms | M | GPU-COST-AUDIT §5.1 |
| Projector, per update | 0.615 / 0.670 / 0.828 ms | M | GPU-COST-AUDIT §2 |
| Projector, per frame at 60 | +0.66 / +0.77 / +1.20 ms | M | GPU-COST-AUDIT §3.1 |
| Multiview, per update | 0.233 / 0.252 / 0.343 ms | M | GPU-COST-AUDIT §2 |
| Software record, preview→+record | +0.56 / +0.90 / +1.78 ms | M | GPU-COST-AUDIT §3.2 |
| 4K software 2 outputs | 5.19 ms (p95 8.74) | M | GPU-COST-AUDIT §3.2 |
| 4K software + projector | 7.01 ms (p95 11.50) | M | GPU-COST-AUDIT §3.2 |
| Link JPEG delta | +0.25 / +0.30 / +0.85 ms | M | GPU-COST-AUDIT §5.5 |
| Zero read-backs with NVENC | 0 BGRA, 0 NV12 per 100 frames | M | GPU-COST-AUDIT §3.1 |
| Encoder hand-off | 1 copy/encoder, < 0.05 ms render | M | GPU-COST-AUDIT §2 |
| 3-encoder shared-NV12 saving | 3.0 / 5.3 GB/s | E | OBS-GPU-CATALOG App. A |
| PDH vs NVML, 4K60 HEVC | 98.9–99.9 % vs 5–7 % | M | SCHEDULING §7.3 |
| 2×1440p60 NVENC | 33–39 % encoder, 60 fps each | M | SCHEDULING §3.3 |
| P5 / P5+qres / P3 capacity, 1080p | 302 / 322 / 665 fps | M/E | STREAM-PATH §5.1; LOW-GPU §6.3 |
| P5 capacity, 1440p | 167 fps | M | STREAM-PATH §5.2 |
| P5 capacity, 4K | 74 fps | E | LOW-GPU §6.3 (area extrapolation) |
| Browser decode | 9.68 / 17.22 / 38.88 ms | M | SOURCE-GPU-COST §3.1 |
| Link JPEG decode | 7.92 / 14.05 ms | M | SOURCE-GPU-COST §3.1 |
| Nested compose, 1080p 4-item | 4.1–6.5 ms | M | SOURCE-GPU-COST §3.1 |
| Nested replay, 1440p | 16.4 / 8.7 ms | M | OBS-WINS frame table |
| Transition fade, 1440p | 1.636 ms + 2.33 read-back | M | OBS-WINS; LOW-GPU §3.6 |
| Aux preview pass, 1440p | 0.330 ms | M | OBS-WINS after-only |
| Scaled NV12 1440p→1080p | 0.730 ms (call) / 0.346 ms (incremental) | M | OBS-WINS; GPU-COST-AUDIT §2 |
| Async submit→poll→map | ~0.1 ms wall | E | MICRO §1 |
| Lanczos: M1 saving | 0.1–0.3 ms per 1440p layer | E | MICRO §7.1 |
| 13–21 % figures | PDH 3D engine, 1440p capture | M | PERFORMANCE-AUDIT §1; PROGRESS.md |
| Pixel counts | 8.29 / 14.75 / 33.18 MB BGRA; 3.11 / 5.53 / 12.44 MB NV12 | arithmetic | — |

## Appendix B — the five changes, mapped to the docs that justify them

| # | Change | Primary evidence | Secondary |
|---|---|---|---|
| 1 | Preview off the CPU round trip | GPU-COST-AUDIT §5.1 (0.51–0.53 ms per preview frame; 0.30–0.35 avoidable) | OBS-RENDERING §4, §9; TEXTURE-FIRST §3.1 |
| 2 | Software encoders at NV12 | GPU-COST-AUDIT §5.2 (+0.56/+0.90/+1.78 ms; 2.7× bytes) | STREAM-PATH §10.2; TEXTURE-FIRST §3.7 |
| 3 | Aux previews without recompose/block | GPU-COST-AUDIT §5.4 (0.62–0.83 ms/update; 7.01/11.5 p95) | OBS-GPU-CATALOG §9 rank 2; TEXTURE-FIRST §3.3–3.4 |
| 4 | Link JPEG at receiver size | GPU-COST-AUDIT §5.5 (+0.25/+0.30/+0.85 ms) | TEXTURE-FIRST §3.9 |
| 5 | Shared NV12 per geometry for encoders | OBS-GPU-CATALOG §9 rank 1, App. A (3.0/5.3 GB/s) | STREAM-PATH §10.1; TEXTURE-FIRST §3.8, §4 |
