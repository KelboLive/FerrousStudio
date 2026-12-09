# The 3D engine under filters, transitions and scaling — what the passes cost and what can go

**Status: evidence + ranked moves. No behaviour changed by this round.** The only code added is
bench instrumentation (`render_bench` knobs, `tools/bench-fx3d.ps1`) so the pass *count* is measured
instead of argued.

Worktree `fs-fx-3d`, branch `perf/fx-3d-cost`, off `ui/modern-shell` @ `baba03a`.
Measurements: `render_bench` **dev** profile, 5 s measured after a 4 s warm-up, **sequential** (one
process at a time), RTX 4070 Ti SUPER, Dx12, 60 fps loop.

## Contention status — read this before quoting a number

This machine runs several agent lanes at once and two of them bench the same GPU. **Every row quoted
below was re-run after the other lanes' benches stopped and passes this gate**: frame-interval
`sd < 1.5 ms`, `gpu resets 0`, `cpu fallback false` (the JSON now carries the last two, and the
console line prints them — a row that fell back to the CPU compositor is not a GPU row).

A first batch was taken while a `render_bench` from another lane was running: 7 of 15 rows had
`sd` 8–42 ms and three processes were killed mid-run, leaving no JSON. Its console log is preserved in
`docs/wip/fx3d-contended-1/` and **is not quoted anywhere**.

**The gate covers frame pacing and fallback, not GPU occupancy.** Another lane's GPU work does not
disturb a 16.67 ms interval when there is headroom, but it does inflate the compositor's own timestamps
— so the `compose GPU` column is the one thing that moved between clean runs of the same row. Pass
counts and frame intervals reproduced exactly. The corrections, all from the same source rows re-run
on the final binary:

| row | first clean batch | final (quoted) | note |
|---|---:|---:|---|
| `f-layers3-720` compose GPU | 0.071 ms | **0.036 ms** | −49 % |
| `g-layers6-720` compose GPU | 0.109 ms | **0.078 ms** | −28 % |
| `i-layers3-1080` compose GPU | 0.151 ms | **0.034 ms** | −77 % (the outlier that made the column look non-monotonic) |
| `j-layers6-1080` compose GPU | 0.107 ms | **0.082 ms** | −23 % |
| `k-identity6` compose GPU | 0.108 ms | **0.084 ms** | −22 % |
| `n-luma-play` compose GPU | 0.017 ms | **0.013 ms** | −24 % |
| `m-light` compose GPU | 0.021 ms | **0.020 ms** | within spread |
| `o-luma-idle` compose GPU | 0.021 ms | **0.019 ms** | within spread |
| `n-luma-play` composes/frame | 3.00 | **3.00** | unchanged |
| every `filter passes` / `compose passes` / `layer draws` | — | **unchanged** | the counts are the deliverable, not the timestamps |

Two more numbers moved between the discarded contended batch and the first clean one, and the clean
ones are used: `luma` composes/frame 2.24–2.68 → **3.00**, and `filters` 3 layers @720p compose GPU
0.062 → 0.036 ms.

Practical reading: the **pass counts repeat exactly** across every run; the **ms column is an order of
magnitude on a shared GPU** and is never the basis of a ranked move except through the fuse test below,
which is an in-process A/B (200 frames each, same process) and still moved 0.123–0.147 ms between runs.

Where a figure below is *derived* rather than measured it says so.

Instruments: `pipe/frame` (`compose passes`, `filter passes`, `layer draws`, `prefix`, `vram`), the
`compose GPU` timestamp sample, and the ignored test
`cargo test -p ferrous-render --lib -- --ignored --nocapture filter_chain_gpu_time` for the per-pass
GPU time of a 1080p filter chain. Raw run logs and JSON: `docs/wip/fx3d/`.

## 1. Pass inventory for a filtered scene

### What a "pass" is here

A 3D pass is one `wgpu::RenderPass`. Per frame the program canvas gets:

| pass | counter | when |
|---|---|---|
| composite | `compose passes` | every composed frame (1) |
| filter chain | `filter passes` | **one per filtered layer**, not per filter |
| prefix precompose | **not counted** | only on a B4 build frame (a separate offscreen pass, `gpu.rs:7056-7063`) |
| preview rescale | **not counted** | only when the compose size ≠ the dock size |
| NV12 luma + chroma | `nv12 passes` (2) | only when an encoder/Link wants NV12 |
| transition scratch ×2 + mix | `compose passes` (+2) | only while a transition plays |

Scaling, rotation and antialiasing are **not passes**: they are branches of the composite fragment
shader (`gpu.rs:724-745` area-average up to 8×8 taps; `:839-844` one-pixel edge coverage for a rotated
quad). A shrunk or rotated layer costs more per *pixel* in the composite, not another pass.

### Counts, measured

`filters` row; a "filter group" is one layer's chain. `G` = filtered layers. Compose is at
1280×720 (preview-only) or 1920×1080 (`FERROUS_BENCH_PREVIEW_WIDTH=1920`, the same size an output
would force). Every row here: `filter passes == G`, `compose passes == 1`.

| row | compose | steps/chain | G | compose passes | filter passes | layer draws | compose GPU ms/frame |
|---|---|---:|---:|---:|---:|---:|---:|
| `a-chain1` | 1280×720 | 1 | 1 | 1.00 | 1.00 | 2.00 | 0.007 |
| `b-chain3` | 1280×720 | 3 | 1 | 1.00 | 1.00 | 2.00 | 0.007 |
| `c-chain6` | 1280×720 | 6 | 1 | 1.00 | 1.00 | 2.00 | 0.007 |
| `d-chain6-nofuse` | 1280×720 | 6, fusion off | 1 | 1.00 | **6.00** | 2.00 | 0.007 |
| `e-layers1-720` | 1280×720 | 3 | 1 | 1.00 | 1.00 | 2.00 | 0.007 |
| `f-layers3-720` | 1280×720 | 3 | 3 | 1.00 | 3.00 | 4.00 | 0.036 |
| `g-layers6-720` | 1280×720 | 3 | 6 | 1.00 | 6.00 | 7.00 | 0.078 |
| `h-layers1-1080` | 1920×1080 | 3 | 1 | 1.00 | 1.00 | 2.00 | 0.012 |
| `i-layers3-1080` | 1920×1080 | 3 | 3 | 1.00 | 3.00 | 4.00 | 0.034 |
| `j-layers6-1080` | 1920×1080 | 3 | 6 | 1.00 | 6.00 | 7.00 | 0.082 |

**Passes per frame: 2 / 4 / 7 for 1 / 3 / 6 filter groups.** The count is identical at preview size
and at 1080p; only the pixels per pass change (2.25×), because the composite follows the compose size
while **every filter pass runs at the layer's own size** (`gpu.rs:6452-6458` passes
`(l.frame.width, l.frame.height)`). A 1080p game layer therefore filters 1080p even when the dock
composes at 720p.

The three-layer rows' `layer draws` (4.00, 7.00) are the composite's draws, so they also show what the
filter count does *not* include: the extra full-canvas layers themselves cost composite time — the
7-draw rows read 0.078–0.084 ms/frame against `light`'s 3 draws at 0.020, i.e. **≈0.012–0.015
ms/frame per extra full-canvas area-sampled layer** (≈0.7–0.9 ms/s at 60 fps).

`compose GPU` is the **composite only**: `k` (six layers, identity chains, `filter passes 0.00`) reads
0.084 and `g` (the same six layers, six real chains) reads 0.078 — six 1080p filter passes sit inside
the repeat spread of that sample, i.e. they are not in it. That is why this column is not the filter
cost, why it only ever says "how many full-canvas draws went through the composite" (2 draws 0.007–0.012,
4 draws 0.034–0.036, 7 draws 0.078–0.084), and why the per-pass figure below comes from the chain
timing test instead.

### What is fused and what is not

Fused — consecutive pointwise steps in one chain become **one** pass and one bind group
(`gpufx.rs:583-631`): colour correction, chroma key, LUT, background-removal mask. Measured:
1, 3 and 6 pointwise steps on one layer are all `filter passes 1.00` (`a`/`b`/`c`); with fusion off
the same six steps are `6.00` and create 8 bind groups (`d`). The ignored timing test measures the
chain itself at 1080p:

```
3 passes 0.123 / 0.133 ms/frame,  fused 1 pass 0.071 / 0.074 ms/frame  (40–47 % lower)
```

so **fusion is worth ≈0.05–0.06 ms/frame on a 1080p layer**, and each additional pass in the same frame
(a second group, or a second filtered layer) ≈0.028 ms (≈1.7 ms/s at 60 fps).

Not fused, by design:

* **a scroll** is its own pass (it moves which source pixel each output pixel reads);
* **a second distinct LUT or mask** in one chain starts a new pass (one of each is bound per pass);
* **more than 8 steps** in one group starts a new pass (`MAX_FUSED`, `gpufx.rs:17`);
* **two layers never fuse** — `G` chains on `G` layers are `G` passes;
* **two canvases never fuse** — the vertical renderer is a second `GpuCompositor` with its own `Fx`
  and re-plans and re-runs the same chains (`compose_vertical`, engine `lib.rs:11240-11358`). Code
  path, not measured this round; the per-canvas saving is the same `G` passes.

Forward reference: the NV12 lane measured the encoder's two NV12 passes at 0.0023 ms/frame. Those are
the *cheapest* pass class and they are additive to, not the same as, a filter pass — the NV12 pass
converts the composed canvas, the filter pass runs on the layer texture before the composite. Every
row above shows `nv12 passes 0.00` (no encoder attached), so nothing here double-counts it.

## 2. Work that cannot change a pixel

### Identity filters — the "drop identity filters" item exists, twice, and is measured at zero

`GpuFilter::is_identity` (`filters.rs:351`) knows a colour step at zero, a scroll of 0 px, a LUT at
amount ≤ 0; `plan()` drops them before they can become a prefix key or a pass (`filters.rs:724`) and
`groups()` drops them again (`gpufx.rs:594`). There is a unit test
(`identity_filters_run_no_pass_and_match_the_plain_layer`, `gpu.rs:12966`). Measured: six layers whose
chains are untouched defaults report **`filter passes 0.00`** (`k-identity6`) while still drawing all
seven layers, i.e. the picture is the unfiltered picture and no pass was recorded.

**Asymmetry worth knowing:** the CPU fallback (`VideoFilterChain::run`, `filters.rs:729+`) applies
every enabled step, identity or not, so `N` untouched filters on the CPU compositor are `N` full-frame
copies. CPU cost, not 3D — recorded here so the two paths are not assumed identical.

### A filtered layer that is fully offscreen — already free

`layer_draws` rejects a layer whose box (circle-bounded when rotated) misses the canvas
(`gpu.rs:2538-2568`), and `keys[i]` is `None` for it, so there is **no upload, no NV12 conversion, no
filter pass and no bind group** (`gpu.rs:6263-6306`). Measured: six filtered full-canvas layers moved
to (−4096, −4096) report **`filter passes 0.00`**, `layer draws 1.00`, and 8 MB of source VRAM instead
of 48 MB (`l-offscreen6`).

### A still filtered layer — already free, by the static prefix

`u-under6-720`: six layers, six chains, five of them still, below the moving box → **`filter passes
1.00`** (only the box), `layer draws 2.00`, against 6.00/7.00 for the same six chains made dynamic.
The prefix bakes the filtered picture once per build and is drawn as one quad (`gpu.rs:6243-6246`).

### The gap: occlusion

There is no coverage/occlusion test in the compositor's `layer_draws` or `prefix_plan` (a grep for an
occluder predicate finds none); the only culls are size, opacity ≤ 0, scale ≤ 0 and the canvas box. A
filtered layer **completely covered by an opaque layer above it** still uploads, filters and draws.
`l-offscreen6` is the proof that the machinery for a free cull exists and yields exactly 0 passes; the
occlusion predicate does not exist. Not measured — the bench has no "fully covered" row. Ranked as
move M1 below because it is the only remaining zero-pixel work in this inventory.

### Passes that only rescale

Two exist, both honest:

* **the preview rescale** — when the compose size ≠ the dock size the compositor draws one extra pass
  at dock size (`gpu.rs:7545-7572`) and, when the shell takes pixels instead of a ring texture, maps a
  BGRA buffer of the same size. It is **not** counted in `compose passes`, which is why `luma` (1080p
  canvas, 1280 dock) shows `compose 3.00` with 1.00 BGRA read-back while `light` (720p canvas, 1280
  dock) shows 1.00 composes with none. A 720p dock under a 1080p canvas therefore costs one extra pass
  per frame, outside the compose counters.
* **the multiview tile pass** — per-cell downsample of a composed scene (`MULTIVIEW-DESIGN.md`), 9
  cells in one sheet pass at 0.020 ms/sheet (30 fps) measured in the audit.

Neither can be dropped: each is the consumer's own picture. Both are candidates for the *video*
engine (§3), not for deletion.

## 3. Scaling: could a `VideoProcessorBlt` do the area-average on the video engine?

**First, there is no pass to move.** The area-average is a branch inside the composite fragment shader
(`gpu.rs:724-745`): `r = max(|∂uv/∂x|·dims, |∂uv/∂y|·dims)`; at `r ≤ 1.25` it is one bilinear tap, above
that an `n×n` grid with `n = ceil(r)` capped at 8 (4 taps at 2:1, 9 at 3:1, 16 at 4:1), premultiplied so
edges do not bleed. Moving it to the video engine means either

* composing at source size and blitting the canvas down — **+1 full-canvas pass and a canvas-sized
  intermediate**, i.e. strictly worse than the taps it removes; or
* a per-source pre-scale (`VideoProcessorBlt` into a canvas-sized texture, once per new source frame,
  cached), and then a 1:1 composite. That is a real design: one blit per source frame instead of
  `N` taps per *compose*, and it pays off exactly when one source lands on several canvases
  (program + vertical + studio + a 9-tile sheet each sample the same 1080p game layer every frame).

**Quality, measured.** The same question — area-average vs a single bilinear tap — was measured for
the output scaler in Q1 (`GPU-BUDGET.md`, the `nv12_scale_bench`/`nv12_scale_dump` runs): 4K→720p, text
scene, Y PSNR against an anti-aliased Lanczos-3 reference **20.63 dB (tap) → 30.90 dB (area)**; 1-px
line-pair Y stdev **109.5 → 36.5**; the aliased tap's encode **1427 KB vs 951 KB** at the same
settings; and the 2:1 control is **bit-identical** because the area path resolves to the tap at ≤2:1.
The Q1 change itself cost **+0.113 ms/frame at 3:1** (0.7 % of a 16.7 ms frame) — the taps are cheap;
the quality they buy is large.

So the honest statement: **at ≤2:1 a `VideoProcessorBlt` is defensible** (the 3D path is a bilinear tap
there too). **Beyond 2:1 the closest measured instance of the same swap — the output scaler at 3:1 —
costs ~10 dB of Y PSNR on high-frequency content**, and the encoder's VP is configured with
`SetStreamAutoProcessingMode(false)` and **no** `VideoProcessorSetStreamFilter` call
(`ferrous-nvenc/src/fabric.rs:550-560`), i.e. the driver's default linear filter — it is not asking for
a wider kernel. A VP-based move therefore needs either a
`VideoProcessorSetStreamFilter(..., FILTER_MODE_CUBIC)` trial or an SSIM/VMAF gate on real content, and
it is a **picture change**, the same class the E2 note already flags in reverse
(`AUDIT-ENCODE-OUTPUT.md`: "those are different filters, so this is a picture change").

**Do not use the 3.57 dB for this.** L3's +3.57 dB is the GPU full-chroma **NV12** pass against the old
CPU BGRA box scale at 4:4:4, 1080p→720p (`LINK-QUALITY-MEASURED.md`): it compares two *NV12 link*
paths, not two layer scalers. Its direction survives; the number does not transfer.

**Verdict: no move.** A shrunk full-canvas layer costs ≈0.015 ms/frame in the composite (above), less
than one filter pass; the only variant worth designing is the shared pre-scale for multi-canvas scenes
(M2), and that is a cache, not an engine hand-off.

## 4. Transitions

Measured, uncontended:

| row | transition | compose | composes/frame | draws | compose GPU | bgra read-backs |
|---|---|---|---:|---:|---:|---:|
| `m-light` | none configured | 1280×720 | 1.00 | 3.00 | 0.020 | 0.00 |
| `n-luma-play` | 400 ms luma wipe, playing | 1920×1080 | **3.00** | 7.00 | 0.013 | 1.00 |
| `o-luma-idle` | **the same wipe configured, never played** | 1280×720 | **1.00** | 3.00 | 0.019 | 0.00 |

The three composes are the two scene pictures into scratch textures plus one mix pass
(`compose_transition`, `gpu.rs:7842-7916`; each `draw_scratch` counts a compose). The mask is
`mask uploads 0.00` per frame — the luma map is uploaded once per map version, not per frame.

`o-luma-idle` is the answer to "is it also 3 composes when idle or merely configured": **no.** A
transition only becomes `ActiveTransition` when the programme scene *changes* and
`duration_frames(cfg, fps)` is `Some` (`engine/lib.rs:7389-7424`), which is `None` for a cut and for a
0 ms duration (`transition.rs:26-45`); configured-and-idle is pass-identical to `light`. Idle is also
unaffected: `light` still composes 1.00/frame, and the still-cursor path does not hold the gate off
(`AUDIT-GPU-PASSES.md` §6).

Two costs ride along with a *playing* transition and are worth naming:

* the canvas is forced to base size (1080p here, `force_base` includes a transition consumer), so a
  720p dock pays the preview rescale pass and one BGRA read-back per transition frame;
* both scenes are gathered and **their filter chains run again** into the scratch pictures
  (`prepare_transition` → `prepare_mode(.., transition = true)` → `fx.run`, `gpu.rs:6119-6126`),
  so a filtered scene pays **2×G filter passes** plus the 3 composes while the wipe runs.

Arithmetic for the event: 400 ms at 60 fps = 24 frames, 2 extra composes each = 48 extra composes per
transition ≈ **0.2–0.6 ms of GPU for the whole event** at the measured 0.013–0.017 ms/frame. It is a
rounding error; the transition is not a 3D-engine item.

## 5. The floor

Irreducible 3D work for a scene on screen, per frame, **per canvas that must show a distinct picture**:

```
passes = 1 (composite) + F_dynamic (one per filtered layer that changes this frame)
       + 1 (preview rescale, only if compose size ≠ dock size, uncounted)
       + 2 (NV12 luma + chroma, only if something wants NV12)
composes during a transition: 3 instead of 1, and filter passes ×2 for the two scenes
```

`F_dynamic` is 0 for a still filtered layer (prefix-baked, `u-under6-720`), 0 for an offscreen one
(`l-offscreen6`), 0 for identity chains (`k-identity6`).

In GPU time on this card, from the measurements above (ms/frame; ×60 for ms/s):

| term | measured (ms/frame) |
|---|---:|
| one composite, 2–3 layers | 0.007–0.020 |
| one composite, 4 full-canvas draws (3 filtered layers) | 0.034–0.036 |
| one composite, 7 full-canvas draws | 0.078–0.084 |
| one extra full-canvas 1080p layer, area-sampled into the composite (derived) | ≈0.012–0.015 |
| one fused filter pass, as a frame's only filtered layer (includes that frame's fx submit) | 0.071 |
| one *extra* filter pass in the same frame (the cost of `G` growing by one) | 0.028 |
| one filter pass on the 320×180 row layer | 0.007 |
| two NV12 passes together (NV12 lane, for reconciliation) | 0.0023 |

So the floor for the realistic gaming shape — 4 layers, one 1080p game layer with one fused chain,
preview dock at 720p — is **2 passes and ≈0.11 ms/frame of 3D GPU (≈6.4 ms/s, 0.64 % of a 60 fps
frame)**: ≈0.036 for the composite with its four draws plus 0.071 for the frame's one filter chain. The
floor does not move by re-arranging passes: it is dominated by the one pass that writes the layer at
source size. What *does* move it is not running that pass (`F_dynamic` → still/covered/identity) or
running it smaller (a shrunk source).

For scale: that same row's `sources + compose` CPU stage is 2.8 ms/frame — **~25× the whole 3D
budget**. The 3D engine is not the app's floor; it is the cheapest thing in the frame. The owner should
read the numbers above as "there is nothing meaningful left to win by removing passes" unless a scene
has many filtered *dynamic full-canvas* layers, which is the one shape that produces real work: six of
them are 7 passes and ≈0.08 (composite, 7 draws) + ≈0.21 (six filter passes in one encoder) ≈ **0.3
ms/frame, ≈18 ms/s**.

## Ranked moves

Ranked by 3D passes removed per unit of risk. Savings are GPU ms/frame and ms/s at 60 fps, from the
table in §5.

### M1 — Eliminate: cull a filtered layer that an opaque layer fully covers (1–6 passes/frame)

Today `layer_draws` knows size, opacity, scale and the canvas box only. A full-canvas opaque layer
above a filtered game layer leaves the game layer's filter pass and composite draw in place.
**Saving: one filter pass per covered layer plus its composite draw** — 0.071 ms/frame (4.3 ms/s) when
the covered layer is the frame's only filtered one, 0.028 ms/frame (1.7 ms/s) for each further one,
plus ≈0.012–0.015 ms/frame of composite draw. Predicate: only layers whose coverage is provably opaque
(alpha 1, a blend mode that is opaque at alpha 1, unrotated rectangle covering the canvas) — `Normal`
at opacity 1 qualifies; `Multiply`/`Darken` fade towards white and do **not**. Risk: a wrong predicate
is a visible missing layer; the conservative whitelist is the same shape as `damage`'s. Not measured
this round (no covered row); the cull machinery it would reuse is measured at exactly 0
(`l-offscreen6`).

### M2 — Less often: one filtered frame per source, not per canvas (G passes per extra canvas)

`compose_vertical` (and the studio/projector/sheet paths) re-plan and re-run the same chains on their
own compositor. For a filtered gaming scene with a vertical output that is `G` duplicate passes plus a
duplicate upload of the filtered texture — code path, not measured. **Saving: ≈0.07 ms/frame (4.3 ms/s)
for `G`=1** (the second canvas's own fx submit), ≈0.21 ms/frame (12.6 ms/s) for `G`=6, per extra
canvas. Shape: key the filtered texture on (source frame identity, plan) and hand the same texture to a
sibling compositor on the same `wgpu::Device` (the siblings already share the device,
`gpu.rs:4440-4482`); a compositor on another device falls back to today's path. Risk: a shared texture
must outlive both submits (the shared-ring hold machinery already does this for capture textures).

### M3 — Smaller: run the filter pass at the drawn size when the layer is shrunk ≥2:1 (3–4× the pass)

The pass runs at `(frame.width, frame.height)` regardless of the layer's on-canvas size, so a 4K
source drawn at 1080p filters 4× the pixels it can show. Filter the downscaled copy instead: a 4K
filter pass becomes a 1080p one. **Saving: 3× the pass's marginal cost.** The measured marginal cost at
1080p is 0.028 ms/pass and the pass is read+write bound on the layer's pixels, so a 4K layer is ≈4×
that (≈0.11 ms, not measured) and the saving is ≈0.08 ms/frame (≈5 ms/s) per 4K filtered layer.
**Constraints:** the picture changes (filter-then-scale ≠ scale-then-filter for chroma key, LUT and
gamma), so it needs an SSIM/VMAF gate or an opt-in, and it is only legal for chains where the user
accepts the order change. Rank it below M1/M2 for that reason.

### M4 — Smaller: compose a transition at the largest consumer's size, not the base (2.25× for 24 frames)

A wipe with only a 720p dock still composes three 1080p pictures (`n-luma-play` is 1920×1080 with a
1280 dock). Dropping the transition from `force_base` when no output/Link/vcam/encoder/vertical
consumer exists saves 2.25× on 48 composes ≈ **0.3–0.5 ms per transition**. Almost nothing; listed so
nobody spends a day on it.

### M5 — Another engine: nothing else qualifies

The video engine already does the two jobs that suit it: the BGRA→NV12 conversion and the encoder's
canvas→slot copy (`VideoProcessorBlt`). The only 3D pass a VP could take is the layer downscale, and
that is either a worse deal (+1 full-canvas pass) or a measured quality regression beyond 2:1 (§3).
The preview rescale is one pass at dock size for a consumer that has to have that picture; moving it
would need a VP blit of the same pixels. **No change recommended on this evidence.**

`GPU-BUDGET.md` note: none of M1–M4 adds a pass or a texture read per frame — M1 and M2 remove passes,
M4 makes the same passes smaller, and M3 makes one pass 3–4× smaller **but changes pixels**, so it is
the only one of the four that needs the SSIM/VMAF parity gate rather than a GPU-budget proof.

## What changed in the tree this round

Bench instrumentation only (no engine, renderer or shell behaviour):

| file | change |
|---|---|
| `crates/ferrous-engine/examples/render_bench.rs` | `FERROUS_BENCH_FILTER_CHAIN`, `_LAYERS`, `_IDENTITY`, `_OFFSCREEN`, `_UNDER`, `FERROUS_BENCH_PREVIEW_WIDTH`, `FERROUS_BENCH_TRANSITION_HOLD`; `filtered_chain_n`; `gpuResets`/`gpuCpuFallback` in the row line and the JSON |
| `tools/bench-fx3d.ps1` | the 16-row matrix, sequential, with the uncontended-retry gate |
| `docs/wip/fx3d/` | `runs.txt` (the console rows) and one JSON per row |
| `docs/wip/fx3d-contended-1/` | the discarded first batch, kept so the contamination is auditable |

Reproduce:

```powershell
# one row
cargo build -p ferrous-engine --example render_bench
$env:FERROUS_BENCH_FILTER_LAYERS=6; $env:FERROUS_BENCH_PREVIEW_WIDTH=1920
.\target\debug\examples\render_bench.exe 5 gpu filters --warmup 4 --json out.json
# the whole matrix (retries any row whose GPU state is not clean)
pwsh -File tools/bench-fx3d.ps1
# the per-pass GPU time of a 1080p chain, fused vs not
cargo test -p ferrous-render --lib -- --ignored --nocapture filter_chain_gpu_time
```

A row is quotable only with `sd < 1.5 ms`, `gpu resets 0`, `cpu fallback false`.
