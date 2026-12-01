# OBS-inspired rendering changes: before/after performance

Status: **baseline measured on `ef4db1b` (release/1.1.2). The "after" numbers are not measured
yet**; the branch changes were still in flight. Fill the after table when the branch tip is final.

This is a harness for the rendering-side OBS-inspired work, not a full-engine benchmark. It measures
the compositor, transitions, preview paths and the test-pattern source in isolation, with fixed
inputs and no display, capture device, encoder or network.

## Method

- **Base commit:** `ef4db1b` (`docs: add the OBS rendering deep dive`), on a clean worktree at
  `C:\Users\Administrator\AppData\Local\Temp\opencode\ferrous-obs-base` (branch `perf/obs-base`).
  Only the two new test files are untracked there; no tracked file differs from `ef4db1b`.
- **Harness:** ignored Rust integration tests, public APIs only:
  - `crates/ferrous-render/tests/perf_obs.rs` — composition, filters, transitions, multiview,
    source projector, timestamp path, nested plan.
  - `crates/ferrous-capture/tests/perf_obs_capture.rs` — repeated `latest_frame()` on the test
    pattern.
- **Timing:** `std::time::Instant` around each operation; **50 warmup + 100 measured** iterations,
  except the second-stage probes marked below (20 + 50). Reported values are the median and the
  nearest-rank p95 of the measured samples.
- **Build profile:** `--release` (`opt-level = 3`, no debug assertions), wgpu D3D12 backend.
- **Measured:** 2026-12-01.
- **Determinism:** frames are generated with integer-only formulas (seeded gradients), the frame
  count and layer layout are fixed, and the scene clock advance is the only wall-clock input in
  the capture test. Every visible source frame is a distinct `Arc<Vec<u8>>`, so the GPU texture
  cache is exercised as it would be with ten different live sources.
- **Memoisation:** `Renderer::compose*` memoises static scenes. Every measured composition calls
  `force_next_draw()` first, so the numbers are drawing cost, not a memo hit. A static scene in
  the real engine would hit the memo and cost approximately 0 ms; that is a separate optimisation
  and is not what these tests compare.
- **1440p** here means **2560x1440** BGRA.

### Hardware / OS

| | |
|---|---|
| GPU | NVIDIA GeForce RTX 4070 Ti SUPER (Dx12) |
| OS | Windows 11 |
| Rust target | `x86_64-pc-windows-msvc` |

### Repro

```powershell
$env:CARGO_TARGET_DIR = 'D:\Kelbo AI Dashboard Projects\FerrousStudio\target'

# render paths (timings off)
cargo test -p ferrous-render --release --test perf_obs -- `
  --ignored --nocapture --test-threads=1

# timestamp path, second run (the env var is read once per process)
$env:FERROUS_GPU_STATS = '1'
cargo test -p ferrous-render --release --test perf_obs -- `
  --ignored --nocapture --test-threads=1 --exact bench_timestamp_gating
Remove-Item Env:FERROUS_GPU_STATS

# test pattern source
cargo test -p ferrous-capture --release --test perf_obs_capture -- --ignored --nocapture
```

Each measurement also prints a machine-readable line:

```text
perf<TAB>name<TAB>median_ms=<ms><TAB>p95_ms=<ms>
```

## Baseline (`ef4db1b`)

### Frame-level GPU paths

Budget at 60 fps = 16.667 ms; at 144 fps = 6.944 ms. Headroom is `budget - median`.

| Path | median ms | p95 ms | headroom @60 | headroom @144 |
|---|---:|---:|---:|---:|
| 1440p, 10 layers, GPU + BGRA read-back | 1.832 | 1.903 | 14.835 | 5.112 |
| 1440p, 10 layers, GPU only (no read-back) | 0.179 | 0.199 | 16.488 | 6.765 |
| 1440p, 20 layers (10 fully offscreen), GPU + BGRA read-back | 1.815 | 1.857 | 14.852 | 5.129 |
| 1440p, 20 layers (10 fully offscreen), GPU only | 0.172 | 0.193 | 16.495 | 6.772 |
| 1440p, 20 layers (all visible), GPU only — reference | 0.281 | 0.302 | 16.386 | 6.663 |
| Multiview: full 1440p compose + `preview_rgba(..., 360)` | 2.093 | 2.137 | 14.574 | 4.851 |
| Source projector: full 1440p compose + BGRA→RGBA rows | 5.388 | 6.679 | 11.279 | 1.556 |
| Nested single item, full 1440p canvas + parent draw (CPU) | 15.756 | 17.570 | 0.911 | -8.812 |
| Nested single item, bounded 1280x720 + parent draw (CPU) | 8.964 | 9.544 | 7.703 | -2.020 |

The 14.7 MB BGRA read-back costs about **1.65 ms** by itself (`1.832 - 0.179`). It dominates every
GPU row that has it, which is why the per-change probes below also report a no-read-back mode. In
the engine, read-back is only requested when a CPU consumer (preview, virtual camera, transition,
JPEG Link) needs pixels; NV12-only output avoids it.

### Per-change probes

These are isolated operations, not additive frame costs. Headroom assumes the operation is the
whole frame's work; use the columns to compare before/after, not to add rows together.

| Probe | median ms | p95 ms | headroom @60 | headroom @144 |
|---|---:|---:|---:|---:|
| GPU filters, 1 layer, none (no read-back) | 0.176 | 0.201 | 16.491 | 6.768 |
| GPU filters, 1 layer, 4 identity filters (no read-back) | 0.261 | 0.277 | 16.406 | 6.683 |
| GPU filters, 1 layer, 1 real colour filter (no read-back) | 0.216 | 0.231 | 16.451 | 6.728 |
| GPU filters, 1 layer, none (+ read-back) | 1.823 | 2.026 | 14.844 | 5.121 |
| GPU filters, 1 layer, 4 identity filters (+ read-back) | 1.942 | 2.029 | 14.725 | 5.002 |
| GPU filters, 1 layer, 1 real colour filter (+ read-back) | 1.890 | 1.945 | 14.777 | 5.054 |
| CPU filters, 1 layer, none | 0.119 | 0.130 | 16.548 | 6.825 |
| CPU filters, 1 layer, 4 identity filters | 17.313 | 18.593 | -0.646 | -10.369 |
| CPU filters, 1 layer, 1 real colour filter | 4.136 | 5.728 | 12.531 | 2.808 |
| 1440p fade, reused scratch | 1.570 | 1.638 | 15.097 | 5.374 |
| 1440p luma wipe ("clock"), cached map + reused scratch | 2.116 | 2.154 | 14.551 | 4.828 |
| 1440p luma wipe, cold `apply` per frame | 2.868 | 3.037 | 13.799 | 4.076 |
| `preview_rgba(360)` from one 1440p frame alone | 0.138 | 0.151 | 16.529 | 6.806 |
| BGRA→RGBA row conversion from one 1440p frame alone | 3.370 | 4.932 | 13.297 | 3.574 |
| Timestamp path, `FERROUS_GPU_STATS` unset | 0.186 | 0.217 | 16.481 | 6.758 |
| Timestamp path, `FERROUS_GPU_STATS=1` | 0.204 | 0.223 | 16.463 | 6.740 |
| Test pattern, 4 `latest_frame()` calls (one engine frame) | 7.037 | 8.460 | 9.630 | -0.093 |
| Test pattern, per `latest_frame()` call | 1.759 | 2.115 | 14.908 | 5.185 |

Rows measured with **20 warmup + 50 iterations** (the rest use 50 + 100): `preview_rgba(360)` alone,
BGRA→RGBA conversion alone, and the cold luma `apply`. All other rows use the standard counts.

At `ef4db1b` the timestamp queries are **always** collected; `FERROUS_GPU_STATS` only enables the
periodic stats log. Both timestamp runs therefore do the same GPU work, and the 0.186 vs 0.204 ms
difference is run-to-run noise (see limitations).

## After (branch tip): to be filled

Same harness, same worktree layout, branch tip on `perf/obs-render`. Do not fill this table from a
different machine, a debug build, or a scene with a different layer layout.

| Path | before median | after median | after p95 | delta |
|---|---:|---:|---:|---:|
| 1440p, 10 layers, GPU + BGRA read-back | 1.832 | TBD | TBD | TBD |
| 1440p, 10 layers, GPU only | 0.179 | TBD | TBD | TBD |
| 1440p, 20 layers (10 offscreen), GPU only | 0.172 | TBD | TBD | TBD |
| 1440p, 20 layers (all visible), GPU only | 0.281 | TBD | TBD | TBD |
| GPU identity filter chain (no read-back) | 0.261 | TBD | TBD | TBD |
| GPU real colour filter (no read-back) | 0.216 | TBD | TBD | TBD |
| CPU identity filter chain | 17.313 | TBD | TBD | TBD |
| CPU real colour filter | 4.136 | TBD | TBD | TBD |
| 1440p fade | 1.570 | TBD | TBD | TBD |
| 1440p luma wipe (steady state) | 2.116 | TBD | TBD | TBD |
| Multiview full compose + preview 360 | 2.093 | TBD | TBD | TBD |
| Source projector full compose + conversion | 5.388 | TBD | TBD | TBD |
| Test pattern, 4 calls per frame | 7.037 | TBD | TBD | TBD |
| Timestamp path, stats unset | 0.186 | TBD | TBD | TBD |
| Timestamp path, stats set | 0.204 | TBD | TBD | TBD |
| Nested single item, full canvas | 15.756 | TBD | TBD | TBD |
| Nested single item, bounded | 8.964 | TBD | TBD | TBD |

After-only tests: if a branch change introduces a preview-width compose
(`Renderer`/engine API that renders the multiview/projector path at the preview size rather than
full canvas + downsample), it cannot compile at `ef4db1b`. Put that measurement in a separate
`perf_obs_after.rs` (or an after-only test in the same file, clearly guarded), run it on the tip,
and add rows labelled "preview-width compose" rather than reusing the baseline row names.

## Per-change: what is measured and what is expected

### 1. 1440p composition, 10 layers, GPU

Ten distinct layers: one opaque 2560x1440 background plus nine 640x360 overlays on a 3x3 grid.
Measured with the default BGRA read-back and again with `set_bgra(false)` to separate GPU drawing
from the 14.7 MB device-to-host copy.

Baseline: **1.832 ms** with read-back, **0.179 ms** GPU-only. The read-back is ~90% of the
end-to-end number. Expect general scene-composition changes to move the GPU-only number; a change
that only removes a read-back or a per-frame allocation will show mainly in the read-back row.

### 2. Layer culling: 20 layers, 10 fully offscreen

Ten visible layers as above plus ten 1280x720 layers placed entirely left of/above the canvas, and
a reference run with those ten on-canvas. The offscreen transforms are fixed; no layer is partially
visible, so a cull is unambiguous.

Baseline: offscreen **0.172 ms** GPU-only versus the ten-layer **0.179 ms** (within noise), while
the all-visible reference is **0.281 ms**. `ef4db1b` already culls fully offscreen GPU layers in
`GpuCompositor::prepare` (no upload, no filter pass, no bind group), so the baseline culling delta
is already zero for this GPU scene. The harness keeps the row to detect a regression, and to show
the potential **~0.11 ms** cost of the ten large layers if any future path stops culling them. If
the branch change extends culling to a path not covered here (CPU composition, nested/engine item
selection), add a probe for that path; this GPU row is not evidence of a change by itself.

### 3. Identity filter elision: four identity filters vs one real filter

One full-canvas 1440p layer with either no filters, four `ColorCorrection` filters whose parameters
are all identity (gamma/contrast/saturation 1, brightness/hue 0, opacity 1), or one real colour
correction (contrast 1.08, brightness 0.04, saturation 1.35). The GPU runs each step as a
full-resolution pass over the source texture; the CPU bakes each step with `apply_plan_cpu`.

Baseline:
- GPU no-read-back: none **0.176 ms**, four identity **0.261 ms** (+0.085 ms, ~0.021 ms/pass),
  one real **0.216 ms** (+0.040 ms). With read-back the difference shrinks to ~0.07 ms because
  1.65 ms of copy dominates.
- CPU: none **0.119 ms**, four identity **17.313 ms** (about **145x** the unfiltered path), one real
  **4.136 ms**. Each CPU filter step is a full 1440p pass, so four identity filters cost four full
  passes.

Expected after identity elision: the identity chain should equal the no-filter case on both paths
(GPU: no extra passes; CPU: no bake/copy), while the one-real-filter case is unchanged. The CPU row
is the one with a large absolute win (up to ~17 ms per filtered layer per frame); the GPU-only row
shows the pass-count win without read-back masking it. A cheap, high-value check is that the
identity row lands within noise of "none" after the change.

### 4. Transitions at 1440p

Two 1440p frames, fixed progress 0.37, measured through `transitions::apply_reusing` the way the
engine runs a transition: a reused scratch buffer and, for the luma wipe, the map resolved once at
transition start rather than looked up per frame. A cold `apply` run (allocation + map lookup every
frame) is included as the pessimistic control.

Baseline: fade **1.570 ms**, luma wipe **2.116 ms**, cold luma **2.868 ms**. The luma wipe costs
~0.55 ms more than a plain blend; the cold path adds another ~0.75 ms. Expected after a transition
path change: steady-state fade/luma should not regress, and the steady-state luma number should
approach fade as per-frame allocation/lookup work is removed. The cold row is context for a
transition that starts on every scene change; it is not the engine's steady-state path.

### 5. Multiview: full 1440p compose + `preview_rgba(..., 360)`

The base engine path for a multiview thumb is a full scene composition followed by a CPU downsample
to 360 px wide. Measured as one operation and with the downsample alone.

Baseline: combined **2.093 ms**; the full compose with read-back is **1.832 ms** and
`preview_rgba(360)` alone is **0.138 ms** (the remainder is run-to-run variation). The dominant
cost is the full-canvas BGRA read-back, not the downsample. If the branch adds a preview-width
compose, the expected win is avoiding the full read-back and the full-canvas draw, so the after
number should be a fraction of 2.093 ms; the exact API does not exist at the base commit, hence the
after-only test rule above.

### 6. Source projector: full canvas compose + BGRA→RGBA row conversion

The base projector composes the watched item into a frame and converts BGRA to RGBA in whole rows,
allocating a right-sized buffer each time the picture changes. Measured as full 1440p compose plus
a full-frame conversion, and the conversion alone.

Baseline: combined **5.388 ms**; conversion alone **3.370 ms** (p95 4.932 ms — the row-wise byte
loop is CPU-bound and the noisiest probe). The conversion is larger than the GPU composition it
follows. Expected after a preview-width/smaller-region path: the conversion shrinks with the
output size (roughly quadratically for a preview width), and the full compose can be bounded or
skipped. Re-run both halves separately after the change so the win can be attributed to the
conversion versus the compose.

### 7. Test pattern: repeated `latest_frame()`

The engine samples a source several times per rendered frame (program, vertical, multiview,
studio). One sample here is **four consecutive `latest_frame()` calls**, i.e. one engine frame's
worth; the per-call figure is the group divided by four.

Baseline: **7.037 ms** per group, **1.759 ms** per call. At `ef4db1b` every call clones and rewrites
the whole 2560x1440 buffer. With the branch's key-based cache, the expected shape is one
regeneration per changed sweep position plus three cheap `VideoFrame` clones per frame; the
per-frame group should approach one call's cost (theoretical upper bound ~4x improvement for this
group), and the compositor also avoids re-uploading the same frame identity for the second and
later consumers. The cache only hits while the sweep position is unchanged; at 1440p the sweep
moves about one pixel per 1.6 ms, so the four calls in a group must stay within that window (they
do in this harness; do not add sleeps between the calls).

### 8. Timestamp path: GPU stats/timing on vs off

Same ten-layer GPU-only composition, run twice in separate processes because the environment is
read once: `FERROUS_GPU_STATS` unset and set. At the base commit the timestamp query set, resolve,
buffer copy and map run on every composition regardless of the variable.

Baseline: **0.186 ms** unset, **0.204 ms** set; `gpu_total_ms` is reported in both runs, confirming
timing is always on at the base. Expected after the gating change: with stats/perf logging unset,
timings are off and the composition should drop the query resolve/copy/map (~0.02 ms in this
no-read-back probe, more visible relative to a small scene); with `FERROUS_GPU_STATS=1` the numbers
should match the baseline and `gpu_total_ms` should be `Some`. The harness prints whether
`gpu_total_ms` was reported, which is the behavioural check independent of the timing noise.

### 9. Nested single item: bounded vs full canvas (context)

`ef4db1b` already passes a lone full-canvas item through and bounds a single unrotated item to the
area the parent shows. This row is included for context, not as a new change. The harness replays
both stages on the CPU: compose the nested scene, then draw the nested result in the parent at
(640, 360) with the plan's transforms. "Full" composes on 2560x1440 and hands the parent a
2560x1440 frame to shrink; "bounded" composes on 1280x720 and hands the parent the same picture
unscaled.

Baseline: full **15.756 ms**, bounded **8.964 ms** (about **1.76x**). This is smaller than the
3.7-5.1x previously measured at 1080p because this replay includes an opaque parent background
fill and the parent's full-canvas pass in both cases, and because both paths produce the same
1280x720 picture. Treat it as a regression guard for the bounded plan, not as a claim about the
nested path's total engine cost.

## Limitations and caveats

- **Not end-to-end.** No encoder, muxer, capture device, audio, UI or network. A full engine frame
  also samples sources, runs transitions, serves previews and may read back; these numbers isolate
  renderer/capture functions.
- **Read-back dominates GPU rows.** The default BGRA path copies ~14.7 MB per frame (~1.65 ms on
  this machine). Changes that only touch draw calls are visible in the "GPU only" rows; do not
  quote the read-back rows as evidence that a draw-path change is small or large without both.
- **Static source textures.** Visible layers use fixed `Arc` buffers, so their GPU textures are
  uploaded on the first frame and cached afterwards. A live video source uploads a new frame every
  tick; upload cost is not represented (the read-back and draw costs are). The test-pattern probe
  isolates the source-side copy.
- **Synthetic content.** Seeded gradients avoid solid-colour fast paths but are not camera/video
  content. Fill rate and pass count are representative; texture-cache/compression behaviour of
  real capture textures is not.
- **Single machine, single run.** RTX 4070 Ti SUPER, Windows 11, D3D12, release build. GPU clocks
  are not pinned and other builds shared the target directory during the run; this shows up most
  in the source-projector conversion p95 and the nested bounded p95. Re-run on a quiet machine
  before publishing exact after/before ratios.
- **p95 over 100 samples** is the 95th of 100 (nearest rank); it is a tail indicator, not a
  guaranteed worst case.
- **Memoisation is deliberately defeated** with `force_next_draw()`. A static real scene would be a
  memo hit (near 0 ms) and is not comparable to these numbers.
- **Transitions are steady-state** (`apply_reusing`, cached luma map). The cold `apply` row is the
  pessimistic per-frame-allocation control and is not the engine's normal path.
- **Timestamp environment is process-wide and read once.** The two timestamp rows come from two
  separate test-process invocations. At the base commit there is no public disable knob, so the
  unset/set difference is noise; after the gating change the unset run is the one that checks the
  new default.
- **After-only APIs.** A preview-width compose for multiview/source projector does not exist at
  `ef4db1b`. Do not force it into the baseline file; add a separate after-only test once the branch
  API is known, and label its rows distinctly.
- **Culling baseline is already zero-delta** on the GPU scene (see section 2). The row is a
  regression guard; any claimed culling win must name the path that was not culled before.

## Files

| File | Role |
|---|---|
| `crates/ferrous-render/tests/perf_obs.rs` | Ignored harness for composition, filters, transitions, multiview, projector, timestamps, nested plan |
| `crates/ferrous-capture/tests/perf_obs_capture.rs` | Ignored harness for repeated test-pattern `latest_frame()` |
| `docs/OBS-WINS.md` | This report; fill the after table on the branch tip |

No tracked source file was modified for this baseline.
