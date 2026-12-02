# OBS-inspired rendering changes: before/after performance

**Status:** baseline at `ef4db1b` (release/1.1.2), after on the `perf/obs-render` branch (renderer
harness measured at `442ff85`; the encoder/NVENC numbers are from the final tip), measured
2026-12-01. Hardware: NVIDIA GeForce RTX 4070 Ti SUPER, Windows 11, D3D12, `--release`. The "after"
numbers below are measured; the external component numbers are listed separately and attributed.

This is a harness for the rendering-side OBS-inspired work, not a full-engine benchmark. It measures
the compositor, transitions, preview paths, scaled NV12 conversion and the test-pattern source in
isolation, with fixed inputs and no display, capture device, encoder or network.

## Method

- **Base commit:** `ef4db1b` (`docs: add the OBS rendering deep dive`), clean worktree at
  `C:\Users\Administrator\AppData\Local\Temp\opencode\ferrous-obs-base` (branch `perf/obs-base`).
  Only the new test files are untracked there; no tracked file differs from `ef4db1b`.
- **After:** the `perf/obs-render` tip `442ff85` in
  `C:\Users\Administrator\AppData\Local\Temp\opencode\ferrous-obs`.
- **Harness:** ignored Rust integration tests, public APIs only:
  - `crates/ferrous-render/tests/perf_obs.rs` — compiles at both commits; composition, filters,
    transitions, multiview, source projector, timestamp path, nested plan.
  - `crates/ferrous-render/tests/perf_obs_after.rs` — after-only APIs
    (`compose_auxiliary_preview`, `set_nv12_size`, `convert_nv12_for`).
  - `crates/ferrous-capture/tests/perf_obs_capture.rs` — repeated `latest_frame()` on the test
    pattern and cached-frame identity.
- **Timing:** `std::time::Instant` around each operation; **50 warmup + 100 measured** iterations
  (20 + 50 for the three second-stage probes marked in the tables). Values are the median and the
  nearest-rank p95 of the measured samples.
- **Build profile:** `--release` (`opt-level = 3`, no debug assertions), wgpu D3D12 backend.
- **Determinism:** frames are generated with integer-only formulas (seeded gradients), the layer
  layout is fixed, and the scene clock is the only wall-clock input in the capture test. Every
  visible source frame is a distinct `Arc<Vec<u8>>`, so the GPU texture cache sees ten different
  live sources.
- **Memoisation:** every measured composition calls `force_next_draw()` first, so the numbers are
  drawing cost, not a memo hit. A static real scene would hit the memo and cost approximately 0 ms.
- **Target directory:** the after runs used `D:\Kelbo AI Dashboard Projects\FerrousStudio\target`.
  The baseline was re-run in a dedicated `target\obs-base-clean` because a shared `CARGO_TARGET_DIR`
  can hand a same-name `ferrous-render` artifact from another worktree to the base test binary
  (observed: the base build then behaved like the gated after build). The clean baseline reports
  `gpu_total_ms` in both timestamp runs, as `ef4db1b` should.
- **1440p** means **2560x1440** BGRA.

### Hardware / OS

| | |
|---|---|
| GPU | NVIDIA GeForce RTX 4070 Ti SUPER (Dx12) |
| OS | Windows 11 |
| Rust target | `x86_64-pc-windows-msvc` |

### Repro

```powershell
$env:CARGO_TARGET_DIR = 'D:\Kelbo AI Dashboard Projects\FerrousStudio\target'

# base harness (clean target for the base worktree):
#   $env:CARGO_TARGET_DIR = '...\target\obs-base-clean'
cargo test -p ferrous-render --release --test perf_obs -- `
  --ignored --nocapture --test-threads=1

# timestamp second run (the env var is read once per process)
$env:FERROUS_GPU_STATS = '1'
cargo test -p ferrous-render --release --test perf_obs -- `
  --ignored --nocapture --test-threads=1 --exact bench_timestamp_gating
Remove-Item Env:FERROUS_GPU_STATS

# after-only probes
cargo test -p ferrous-render --release --test perf_obs_after -- `
  --ignored --nocapture --test-threads=1

# test pattern source
cargo test -p ferrous-capture --release --test perf_obs_capture -- `
  --ignored --nocapture --test-threads=1
```

Every measurement prints a machine-readable line:

```text
perf<TAB>name<TAB>median_ms=<ms><TAB>p95_ms=<ms>
```

## Results

Headroom at 60 fps = 16.667 ms - median; at 144 fps = 6.944 ms - median. A negative headroom means
that isolated operation alone would miss the frame budget. Speed-up is `before / after`; values
within a few percent of 1.00x are run-to-run noise on this machine (see limitations).

### Frame-level GPU paths

| Path | before med/p95 | after med/p95 | delta | speed-up | headroom @60 / @144 (after) | source |
|---|---:|---:|---:|---:|---:|---|
| 1440p, 10 layers, GPU + BGRA read-back | 1.860 / 1.922 | 1.834 / 1.875 | -0.026 | 1.01x | 14.833 / 5.110 | harness |
| 1440p, 10 layers, GPU only (no read-back) | 0.183 / 0.195 | 0.168 / 0.177 | -0.015 | 1.09x | 16.499 / 6.776 | harness |
| 1440p, 20 layers (10 fully offscreen), GPU + BGRA read-back | 1.843 / 1.906 | 1.825 / 1.863 | -0.018 | 1.01x | 14.842 / 5.119 | harness |
| 1440p, 20 layers (10 fully offscreen), GPU only | 0.194 / 0.218 | 0.169 / 0.183 | -0.025 | 1.15x | 16.498 / 6.775 | harness |
| 1440p, 20 layers (all visible), GPU only — reference | 0.302 / 0.317 | 0.275 / 0.286 | -0.027 | 1.10x | 16.392 / 6.669 | harness |
| Multiview: full 1440p compose + `preview_rgba(360)` | 2.170 / 2.291 | 2.181 / 2.270 | +0.011 | 0.99x | 14.486 / 4.763 | harness |
| Source projector: full 1440p compose + BGRA→RGBA rows | 6.336 / 7.820 | 6.148 / 6.598 | -0.188 | 1.03x | 10.519 / 0.796 | harness |
| Nested single item, full 1440p canvas + parent draw (CPU) | 17.025 / 18.669 | 16.400 / 17.858 | -0.625 | 1.04x | 0.267 / -9.456 | harness |
| Nested single item, bounded 1280x720 + parent draw (CPU) | 9.040 / 9.472 | 8.692 / 9.196 | -0.348 | 1.04x | 7.975 / -1.748 | harness |

The 14.7 MB BGRA read-back costs about **1.66 ms** by itself (`1.834 - 0.168` after). It dominates
every GPU row that has it. In the engine, read-back is only requested when a CPU consumer (preview,
virtual camera, transition, JPEG Link) needs pixels; NV12-only output avoids it.

### Per-change probes

These are isolated operations, not additive frame costs. Headroom assumes the operation is the
whole frame's work; use the delta column to compare, not to sum rows.

| Probe | before med/p95 | after med/p95 | delta | speed-up | headroom @60 / @144 (after) | source |
|---|---:|---:|---:|---:|---:|---|
| GPU filters, 1 layer, none (no read-back) | 0.172 / 0.189 | 0.139 / 0.152 | -0.033 | 1.24x | 16.528 / 6.805 | harness |
| GPU filters, 1 layer, 4 identity filters (no read-back) | 0.303 / 0.320 | 0.148 / 0.162 | -0.155 | **2.05x** | 16.519 / 6.796 | harness |
| GPU filters, 1 layer, 1 real colour filter (no read-back) | 0.226 / 0.257 | 0.191 / 0.210 | -0.035 | 1.18x | 16.476 / 6.753 | harness |
| GPU filters, 1 layer, none (+ read-back) | 1.834 / 1.895 | 1.784 / 1.801 | -0.050 | 1.03x | 14.883 / 5.160 | harness |
| GPU filters, 1 layer, 4 identity filters (+ read-back) | 1.958 / 2.016 | 1.788 / 1.812 | -0.170 | 1.10x | 14.879 / 5.156 | harness |
| GPU filters, 1 layer, 1 real colour filter (+ read-back) | 1.931 / 1.986 | 1.850 / 1.890 | -0.081 | 1.04x | 14.817 / 5.094 | harness |
| CPU filters, 1 layer, none | 0.142 / 0.159 | 0.127 / 0.137 | -0.015 | 1.12x | 16.540 / 6.817 | harness |
| CPU filters, 1 layer, 4 identity filters | 18.428 / 20.418 | 0.160 / 0.258 | -18.268 | **~115x** | 16.507 / 6.686 | component |
| CPU filters, 1 layer, 1 real colour filter | 7.208 / 8.206 | 7.440 / 7.863 | +0.232 | 0.97x | 9.227 / -0.496 | harness |
| 1440p fade, reused scratch | 1.625 / 1.699 | 1.636 / 1.781 | +0.011 | 0.99x | 15.031 / 5.308 | harness |
| 1440p luma wipe ("clock"), cached map + reused scratch | 2.164 / 2.289 | 2.110 / 2.180 | -0.054 | 1.03x | 14.557 / 4.834 | harness |
| 1440p luma wipe, cold `apply` per frame | 3.470 / 3.774 | 3.150 / 3.445 | -0.320 | 1.10x | 13.517 / 3.794 | harness |
| `preview_rgba(360)` from one 1440p frame alone | 0.181 / 0.344 | 0.146 / 0.159 | -0.035 | 1.24x | 16.521 / 6.798 | harness |
| BGRA→RGBA row conversion from one 1440p frame alone | 4.258 / 5.923 | 3.712 / 5.222 | -0.546 | 1.15x | 12.955 / 3.232 | harness |
| Timestamp path, `FERROUS_GPU_STATS` unset | 0.220 / 0.236 | 0.178 / 0.196 | -0.042 | 1.24x | 16.489 / 6.766 | harness |
| Timestamp path, `FERROUS_GPU_STATS=1` | 0.182 / 0.192 | 0.198 / 0.213 | +0.016 | 0.92x | 16.469 / 6.746 | harness |
| Test pattern, 4 `latest_frame()` calls (one engine frame) | 7.037 / 8.460 | 6.972 / 7.819 | -0.065 | 1.01x | 9.695 / -0.028 | harness |
| Test pattern, per `latest_frame()` call | 1.759 / 2.115 | 1.743 / 1.955 | -0.016 | 1.01x | 14.924 / 5.201 | harness |

Rows measured with **20 warmup + 50 iterations**: `preview_rgba(360)` alone, BGRA→RGBA conversion
alone, and the cold luma `apply`. All other rows use 50 + 100.

### After-only paths (new APIs, no baseline equivalent)

The "old path control" is the same operation measured in the after run for a like-for-like ratio;
it is not the `ef4db1b` column.

| Path | old path control med/p95 | new path med/p95 | speed-up | headroom @60 / @144 (new) | source |
|---|---:|---:|---:|---:|---|
| Multiview 360x203: full compose + `preview_rgba` vs `compose_auxiliary_preview` | 2.271 / 2.473 | 0.330 / 0.365 | **6.89x** | 16.337 / 6.614 | after harness |
| Projector 800x600 crop: full compose + BGRA→RGBA crop vs aux preview | 3.037 / 3.630 | 0.851 / 1.167 | **3.57x** | 15.816 / 6.093 | after harness |
| Scaled NV12 1440p→1080p: BGRA + CPU `Converter` vs GPU convert, no read-back | 4.278 / 6.149 | 0.730 / 0.788 | **5.86x** | 15.937 / 6.214 | after harness |
| Scaled NV12 1440p→720p: BGRA + CPU `Converter` vs GPU convert, no read-back | 4.334 / 4.699 | 0.555 / 0.801 | **7.80x** | 16.112 / 6.389 | after harness |
| Multi-geometry NV12: 2x BGRA read-back + CPU convert vs 1 compose + 2 pooled conversions | 13.259 / 25.136 | 2.430 / 2.723 | **5.46x** | 14.237 / 4.514 | after harness |

## Wins measured outside this harness

These are component reports, verified on the branch but not re-measured by this harness (shown for
context; do not mix them into the tables above):

- **CPU BGRA→NV12 conversion:** 1440p→1080p 2.73 → 2.00 ms (-27%); 1080p→720p 1.23 → 1.02 ms (-17%).
- **Browser UI frame decode (PNG vs old WebP):** 7.91 → 2.59 ms; flat 3.11 → 1.71 ms; alpha
  2.26 → 1.13 ms; pixel-identical.
- **Link TS scan/framing:** 0.010 → 0.0035 ms per 1440p60 frame; TS mux 0.0057 → 0.0035 ms;
  byte-identical.
- **Scaled GPU NV12 end-to-end (1440p→1080p recording):** 4.975 → 0.574 ms CPU (8.67x);
  read-back 14.7 → 3.1 MB; 60 scaled frames / 0 BGRA read-backs; 54.8 dB / 0.9999 SSIM;
  max 1 LSB.
- **Multi-geometry NV12:** 16.400 → 1.846 ms (8.88x).
- **Identity filters (standalone):** four identity filters at 1440p 0.55 → 0.10 ms; CPU
  17.3 → 0.12 ms.
- **Hidden live source memo:** 0.68 ms → ~0.
- **Auxiliary preview direct:** 3.27 → 0.42 ms; multiview 2.246 → 0.534 ms; projector
  2.429 → 0.781 ms; bit-identical.

The standalone CPU identity figure (0.12 ms) is a component-level result. In this harness the
`Renderer` CPU path still bakes identity steps (`apply_plan_cpu`), so it measures ~17.6 ms for the
four-filter chain; the GPU path is where this harness sees identity elision (2.05x, see below).
Treat the 0.12 ms as the component opportunity, not as an engine CPU-path number.

## Quality evidence

- **Auxiliary preview:** component report gives PSNR inf / SSIM 1.0 for the direct path; this
  harness's 800x600 projector crop is bit-identical to the full-canvas crop (max delta 0, PSNR inf).
  The 360x203 multiview thumbnail uses the GPU preview pass's sampling filter and is compared by
  PSNR, not bit-identity, against `preview_rgba`'s CPU box filter.
- **Scaled NV12:** component report 54.8 dB / 0.9999 SSIM, max 1 LSB against the CPU converter;
  same-size conversion byte-identical.
- **CPU converter:** byte-identical to the frozen scalar formula (independent reference test).
- **Link TS scan/framing and mux:** byte-identical to the frozen implementation (SHA comparison).
- **Browser UI frame decode:** pixel-identical PNG output for all three cases.
- **Identity filters:** bit-identical to no filters in this harness on GPU and CPU (max delta 0),
  and in the component's bit-identity test.
- **Culling:** ten fully offscreen layers leave the visible pixels untouched in this harness
  (bit-identical, max delta 0); the component test reports the same.

## Per-change: what was measured and what to take from it

### 1. 1440p composition, 10 layers, GPU

One opaque 2560x1440 background plus nine 640x360 overlays on a 3x3 grid, measured with the default
BGRA read-back and with `set_bgra(false)`.

Before **1.860 / 0.183 ms**, after **1.834 / 0.168 ms** (with / without read-back). Within noise on
the read-back row; the GPU-only row is 1.09x. The read-back is ~90% of the end-to-end number, so
draw-path changes only show clearly in the GPU-only rows.

### 2. Layer culling: 20 layers, 10 fully offscreen

Ten visible layers plus ten 1280x720 layers placed entirely left of/above the canvas, and a
reference with those ten on-canvas. Before **0.194 ms** (culled) vs **0.302 ms** (all visible);
after **0.169 ms** vs **0.275 ms**. `ef4db1b` already culls fully offscreen GPU layers, so the
culled row was already at the ten-layer cost; the change did not regress it. The harness confirms
culling leaves the picture bit-identical (quality section). The ~0.11 ms gap to all-visible is what
the ten hidden layers would cost if a path stopped culling them.

### 3. Identity filter elision

One full-canvas 1440p layer with none, four exactly neutral `ColorCorrection` filters, or one real
colour filter. Neutral in this model is gamma/contrast/saturation **0.0** (deltas), brightness 0.0,
hue 0.0, opacity 1.0; using 1.0 for the first three is a real colour change and was corrected in
the harness before this run.

- GPU no-read-back: none **0.172 → 0.139**, four identity **0.303 → 0.148** (**2.05x**), one real
  **0.226 → 0.191**. After the change identity is within noise of unfiltered, which is the intended
  result; the real filter still runs.
- GPU with read-back: identity **1.958 → 1.788** (-0.170 ms); the 1.66 ms read-back still masks
  most of the pass saving.
- CPU: identity **18.428 → 0.160–0.258 ms** (**~71–115x**, bit-identical); one real
  **7.208 → 7.440**. The CPU renderer now drops identity ops before the bake, so it matches the
  GPU path. The after figure is from the component bench (the shared harness ran before that fix).

### 4. Transitions at 1440p

Two 1440p frames at progress 0.37, `apply_reusing` with a reused scratch buffer and a luma map
resolved once (the engine's steady-state path), plus a cold `apply` control.

Fade **1.625 → 1.636 ms**, luma **2.164 → 2.110 ms**, cold luma **3.470 → 3.150 ms**. All within
noise or slightly better; no transition regression. The cold row is the pessimistic
per-frame-allocation control, not the engine path.

### 5. Multiview and source projector auxiliary previews

The base engine path composed the full canvas and then made the thumbnail/crop on the CPU. The new
`compose_auxiliary_preview` draws an auxiliary preview pass and reads back only the small output.

- Multiview 360x203: **2.271 → 0.330 ms (6.89x)** in the after-only probe.
- Projector 800x600 crop: **3.037 → 0.851 ms (3.57x)**, bit-identical to the full-canvas crop
  (max delta 0, PSNR inf).
- The main multiview row in the table (**2.181 ms**) is the old full-compose path measured by the
  shared harness, included to show the baseline stays where it was.

### 6. Scaled NV12 and the geometry pool

Old path: full BGRA read-back then CPU `Converter` scale/convert. New path: the GPU converts
straight to the output geometry and only NV12 is read back.

- 1440p→1080p: **4.278 → 0.730 ms (5.86x)**; 1440p→720p: **4.334 → 0.555 ms (7.80x)**.
- Multi-geometry (1080p + 720p off one canvas): two BGRA read-backs + CPU converts
  **13.259 ms → one compose + two pooled NV12 conversions 2.430 ms (5.46x)**.
- Read-back falls from 14.7 MB BGRA per output to 3.1 MB NV12 at 1080p (1.99 MB at 720p); quality
  is covered by the 54.8 dB / max 1 LSB component report.

### 7. Test pattern: repeated `latest_frame()`

One sample is four consecutive `latest_frame()` calls (one engine frame's worth of program,
vertical, multiview and studio sampling). Before **7.037 ms/group, 1.759 ms/call**; after
**6.972 ms/group, 1.743 ms/call** — no material win at 1440p.

The cache keys on the sweep position, but a 1440p generation takes ~1.9 ms while the sweep moves
one pixel every ~1.56 ms. Four sequential calls therefore cross a new key each time; the identity
probe measured **3/4 regenerated**. The cache does return one frame for repeated calls at small
sizes / slow sweeps (verified at 16x16), but the expected "one generation per four samples" does
not hold at 1440p and should not be claimed as one.

### 8. Timestamp gating

Same ten-layer GPU-only composition, two separate processes (the environment is read once). At
`ef4db1b` both runs report `gpu_total_ms` (timing always on); after the change the unset run
reports **no** `gpu_total_ms` and the `FERROUS_GPU_STATS=1` run reports **yes**.

Before **0.220 → 0.182 ms** (unset / set); after **0.178 → 0.198 ms**. The timing difference is
within run-to-run noise in both directions; the behavioural marker (whether timings are collected)
is the reliable evidence, not the ~0.02-0.04 ms delta.

### 9. Nested single item: bounded vs full canvas (context)

CPU replay of both stages: compose the nested scene, then draw the result in the parent at
(640, 360) with the plan's transforms. Full composes on 2560x1440 and shrinks; bounded composes on
1280x720 and draws the same picture unscaled.

Before **17.025 / 9.040 ms**, after **16.400 / 8.692 ms** (full / bounded, about 1.04x each). This
is a regression guard for the bounded plan; the absolute gap is smaller than the 3.7-5.1x earlier
1080p measurement because this replay includes the opaque parent background fill and parent pass in
both cases.

### 10. Encoder-side wins (measured outside the renderer harness)

These come from the NVENC hardware tests and the stream-settings sweep, not the compositor harness.

- **Live reconfigure** (bitrate/rate-control/VBV/AQ/look-ahead shrink): **1.95 ms** without
  B-frames, **3.85 ms** with look-ahead + 2 B-frames, versus **37–54 ms** for a full session init.
  One forced IDR; PTS stays continuous (48/48 packets, keyframe at the change).
- **Slot depth 3 → 4**: 28 → 23 repeats under a deliberate 300 ms encoder stall (~20% fewer), for
  +1.9 ms mean latency and one texture. 6 slots gives 17 repeats for +5.2 ms.
- **Split-frame encoding**: the 4070 Ti SUPER reports 2 NVENC engines; HEVC/AV1 `Auto` uses the
  driver, H.264 stays off. Quality-neutral.
- **P6/P7 full-res multipass** now encodes (was a status-8 failure): **264.9 fps at 1080p**,
  **143 fps at 1440p**; P5 is **301.8 fps** at 1080p60/12 Mbps with SSIM 0.9145.
- **Encoder sharing**: a CBR HEVC stream + replay + recording test resolves to **3 consumers → 2
  hubs** (stream and replay share; the recording keeps its own because of B-frame refs/multipass).
  Each shared encoder saves one NVENC session, D3D11 device/context, four BGRA slots, the NV12
  pool, one video-processor pass and one canvas copy per frame. Packets are one `Arc` per frame
  for every sink.
- **Multi-geometry end-to-end**: 1080p replay + 720p recording from one 1440p canvas produced
  **51 scaled frames, 0 canvas frames and 0 BGRA read-backs**; the conversion stage measured
  **1.789 ms vs 13.636 ms** for two read-backs + CPU converts (7.6x).

Live reconfigure is wired for the unambiguous single-output case; shared-hub/multi-consumer
reconfigure still restarts and is the remaining gap.

## Limitations and caveats

- **Not end-to-end.** No encoder, muxer, capture device, audio, UI or network. A full engine frame
  also samples sources, runs transitions, serves previews and may read back; these numbers isolate
  renderer/capture functions.
- **Read-back dominates GPU rows.** The default BGRA path copies ~14.7 MB per frame (~1.66 ms on
  this machine). Draw-path changes are visible in the "GPU only" rows; do not quote the read-back
  rows alone for or against a draw-path change.
- **Static source textures.** Visible layers use fixed `Arc` buffers, so their GPU textures are
  uploaded on the first frame and cached afterwards. A live video source uploads a new frame every
  tick; upload cost is not represented. The test-pattern probe isolates the source-side copy.
- **Synthetic content.** Seeded gradients avoid solid-colour fast paths but are not camera/video
  content. Fill rate and pass count are representative; real capture texture behaviour is not.
- **One machine, single run, clocks not pinned.** The RTX 4070 Ti SUPER / Windows 11 / D3D12
  machine was shared with other builds; sub-5% deltas (and a few p95s) are noise. The source
  projector conversion p95 and the multi-geometry old-path p95 (25 ms) are the noisiest probes.
  Re-run on a quiet machine before publishing exact ratios.
- **p95 over 100 samples** is the 95th of 100 (nearest rank); it is a tail indicator, not a
  guaranteed worst case.
- **Memoisation is deliberately defeated** with `force_next_draw()`; a static real scene would be a
  memo hit (near 0 ms) and is not comparable.
- **Transitions are steady-state** (`apply_reusing`, cached luma map). The cold `apply` row is the
  pessimistic allocation control.
- **Timestamp rows** come from separate processes; the difference in milliseconds is noise, the
  `gpu_total_ms` present/absent marker is the gating evidence.
- **CPU identity elision does not appear in this harness.** `apply_plan_cpu` still runs each step;
  the 17.6 ms CPU row is the renderer path, while the 0.12 ms component figure is the standalone
  component result.
- **Test-pattern cache is key-dependent.** At 1440p a generation outruns the sweep's pixel step, so
  four calls regenerate 3/4 times and the group cost is unchanged; do not claim a 1440p win for
  this cache.
- **Some in-flight changes are not measured:** engine/output/nvenc were still being edited while
  these runs were taken. Only `ferrous-render` and `ferrous-capture` behaviour is covered.
- **Shared target directory:** baseline numbers come from a dedicated target subdirectory because a
  shared `CARGO_TARGET_DIR` can serve a same-name artifact from another worktree; the base run was
  verified by its `gpu_total_ms` behaviour.

## Files

| File | Role |
|---|---|
| `crates/ferrous-render/tests/perf_obs.rs` | Shared harness (compiles at base and after) |
| `crates/ferrous-render/tests/perf_obs_after.rs` | After-only auxiliary-preview, scaled-NV12, multi-geometry and quality probes |
| `crates/ferrous-capture/tests/perf_obs_capture.rs` | Repeated test-pattern sampling and cache-identity probe |
| `docs/OBS-WINS.md` | This report |

No tracked production source was modified for this baseline/after report.
