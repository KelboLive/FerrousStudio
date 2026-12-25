# The 3D engine under filters, formats, the UI and the present — one inventory, one ranking, one floor

**Status: reconciled documentation. No behaviour changed by this merge and no benchmark was run for
it** (seven lanes were on the GPU). Every number below is the number its lane wrote, at the commit in
the table; none was re-run, rounded, re-derived or "improved". Where two lanes measured the same thing
and disagree, both numbers are here and §10 says which is which.

Three lanes each wrote a copy of this file. This is the merged copy; it supersedes all three and should
be the only `docs/archive/PERF-3D-ENGINE.md` that lands.

| copy | worktree | branch @ commit | what it brought |
|---|---|---|---|
| fx | `D:\Kelbo AI Dashboard Projects\fs-fx-3d` | `perf/fx-3d-cost` @ `a0da412` | filters, scaling, transitions, the pass inventory, the floor |
| NV12 | `D:\Kelbo AI Dashboard Projects\fs-nv12-3d` | `perf/nv12-off-3d` @ `4f45db8` | the NV12/format-conversion path, the per-engine split, the VP no-go |
| UI | `D:\Kelbo AI Dashboard Projects\fs-ui-3d` | `perf/ui-3d-cost` @ `d04a615` | the UI/present cost, redraws vs pixels, the glass measurement |

Produced on `docs/perf-3d-reconcile` in worktree `D:\fs-doc-3d`, created from `ui/modern-shell` @
`641f0a0` (branch head at merge time: `275b140`, the `CLAUDE.md` queue update). The merge touches this
file only.

Attribution: **fx**, **NV12** and **UI** name the lane that produced a number. Two further lanes
contribute only the preview-pass figures in D1: the **preview-cost** lane (in-app preview timing) and
the **DXGI** lane (a standalone preview probe). Tables carry a *Lane* column; prose names the lane the
first time its number is used.

A number is **measured** unless marked **derived** (arithmetic from measured inputs) or **estimate**.
Those marks are the source lanes' own.

---

## 1. How this was measured

### 1.1 Instruments

- `render_bench`, **dev** profile (`optimized + debuginfo`), one process at a time, RTX 4070 Ti SUPER,
  Dx12, 60 fps loop. The fx lane ran 5 s measured after a 4 s warm-up; the NV12 lane ran 10 s after a
  3 s warm-up and used 296/300 and 300-frame windows.
- `tools/ui3d-bench` — a headless DX12 device (no window, no surface), a shape mix tessellated into an
  offscreen `Bgra8UnormSrgb` target the size of the window, 300 passes per batch, fastest of three
  batches, one encoder-level timestamp pair. It is a detached crate (`[workspace]` in its
  `Cargo.toml`): the workspace build does not build it and it is not in the app's dependency graph.
- The instruments themselves: `FERROUS_PERF_LOG=1`, `FERROUS_GPU_STATS=1` (and
  `FERROUS_CAPTURE_STATS=1`, `FERROUS_STARTUP_LOG=1` for the paths not quoted here).
- The UI lane's app figures are the owner's 2026-12-09 00:53–01:35Z session as recorded in
  `HUNT-PRESENT.md` (window 2560×1369 pt @ 1.00×, `theme=glass glass=2`, `preview_max_fps=15`, GPU
  preview on). Its bench ran on the same box at 2640 of 3120 MHz — **clocks were not boosted, so add
  ~18 % for a boosted card**.

### 1.2 The perf line, and the rule for `other`

`FERROUS_PERF_LOG=1` prints one `gpu busy` line per interval. The line as quoted in this document's
sources (`encode-mixed`, before the segment marks existed):

```
| gpu busy 37.09 ms/s (ui 0.00, compose 0.73, encode 0.14, other 36.22), ts pairs ...
```

The tree at `641f0a0` inserts the five segment spans before `other`, so the same line reads with
`copy`, `readback`, `nv12`, `preview` and `feed` named and `other` reduced to what none of them
explain.

- `ui` — the shell's UI pass (reported through `report_ui_gpu`).
- `compose` — the compositors' timed render passes (`gpu[0]+gpu[1]`).
- `encode` — `gpu[3]+gpu[4]`, i.e. the compositor's NV12 pass. The bucket is named `encode` but it is
  the *compositor's* conversion; the in-process encoder's own VP blit is on the video engine and is not
  in this number.
- `copy`, `readback`, `nv12`, `preview`, `feed` — five spans from timestamp marks inside one compose
  submission (`SEGMENTS = 5`, `SEG_TS_INDEX` in `gpu.rs`), resolved with the existing pair. A device
  without `TIMESTAMP_QUERY_INSIDE_ENCODERS` is unchanged.
- `other` — the residual: `compose total` minus the named passes and the five spans.

**`other` must stay near zero.** A non-zero `other` is unmarked work in the submission — a finding, not
a shrug. It is what made the `encode-mixed` row read `other 36.22` of `37.09 ms/s`; the segment marks
exist so that 36.22 can be attributed instead of watched.

The shell's own half is reported separately as `outside` (tessellation + egui render + submit + present
+ the DXGI frame-latency wait + pacing). A present-bound frame can only show up in `outside`, which is
why no pass timestamp could ever have found it. `ui` is the time inside `ui()`.

The per-frame counters quoted throughout are the `pipe/frame` line: `compose passes`, `filter passes`,
`layer draws`, `prefix`, `readbacks` (`bgra`), `nv12 passes`, `canvas copies`, `slot copies`,
`vp blits`, `sessions`, `vram`, plus the per-pass `main canvas` / `compose total` /
`NV12 conversion (main)` timings.

### 1.3 What a quotable row is

- **fx gate:** `sd < 1.5 ms`, `gpu resets 0`, `cpu fallback false` (the last two are in the row line and
  the JSON). A row that fell back to the CPU compositor is not a GPU row. A first batch taken while
  another lane's `render_bench` was running had 7 of 15 rows at `sd` 8–42 ms and three processes killed
  mid-run; its log is preserved in `docs/wip/fx3d-contended-1/` and is **not quoted anywhere**.
- **NV12 rule:** runs whose `frame interval`, `lagged` or `missed` showed contention were discarded, not
  averaged. The `4k` row is used for its **counters** only, never its milliseconds.
- **The gate covers frame pacing and fallback, not GPU occupancy.** Another lane's GPU work does not
  disturb a 16.67 ms interval when there is headroom, but it does inflate the compositor's own
  timestamps. So the pass **counts repeat exactly** across runs, while the **ms column is an order of
  magnitude on a shared GPU** and is never the sole basis of a move. The one in-process A/B in this
  document (fused vs unfused, 200 frames each, same process) still moved `0.123–0.147 ms` between runs.
- The two lanes benched the same GPU at the same time: the NV12 lane names the fx lane's
  `5 gpu filters` rows as its contention, and one NV12 run fell back to the CPU compositor because the
  adapter was busy. Both lanes discarded those runs.

### 1.4 What moved between runs, kept

The fx lane re-ran the clean batch; the **final** column is what every table in this document uses.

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

Two more numbers moved between the discarded contended batch and the first clean one, and the clean ones
are used: `luma` composes/frame `2.24–2.68 → 3.00`, and `filters` 3 layers @720p compose GPU
`0.062 → 0.036 ms`.

---

## 2. Inventory — every pass in one table

### 2.1 What a "pass" is here, and what is not

A 3D pass is one `wgpu::RenderPass`. Per frame the program canvas gets: one composite; one filter pass
per **filtered layer** (not per filter); the two NV12 passes only when an encoder/Link wants NV12; and
three composes instead of one while a transition plays. The prefix precompose and the preview rescale
are real passes but are **not counted** in `compose passes`.

Scaling, rotation and antialiasing are **not passes**: they are branches of the composite fragment
shader (area-average up to 8×8 taps; one-pixel edge coverage for a rotated quad). A shrunk or rotated
layer costs more per *pixel* in the composite, not another pass.

`wgpu` submits **everything** to one D3D12 **DIRECT** queue (one `queue.submit` per frame), so the
render passes and `copy_texture_to_buffer` both count as `engtype_3D` in Windows' per-engine counters.
The only real off-3D engines in the tree are the D3D11 video processor in `ferrous-nvenc` and the link
decoder's VP.

### 2.2 The table

`ms/s @60` is filled only where the source lane paired it with `ms/frame`; a dash means the lane did not
state that figure, not that it is zero.

| pass / work | engine | passes / frame | size | ms / frame | ms/s @60 | counter | lane | notes |
|---|---|---|---:|---:|---:|---|---|---|
| Composite (program canvas) | 3D (DIRECT) | 1 | canvas | `0.0122` (encode-mixed), `0.0061` (encode), `0.007–0.084` (fx rows, §2.3) | `0.6` (NV12, at 0.01) | `compose passes` | fx · NV12 | composite only; excludes filter passes |
| Filter chain | 3D (DIRECT) | 1 per filtered layer | layer size | `0.071` first / `0.028` extra @1080p; `0.007` @320×180; `0.01` (NV12 inventory) | `1.7` per extra | `filter passes` | fx · NV12 | see §10, D2 |
| Prefix precompose | 3D (DIRECT) | not counted | canvas | — | — | not counted | fx | B4 build frames only |
| Preview rescale / downscale | 3D (DIRECT) | 1 | preview size (720p) | `~0.01` (NV12, estimate); `0.01–0.02` in-app (preview-cost); `0.039–0.046` standalone (DXGI) | `~0.6` (NV12) | not counted | NV12 · preview-cost · DXGI | see §10, D1 |
| NV12 encode — luma | 3D (DIRECT) | 1 | 1080p (dst) | `~0.0018` | `~0.11` | `nv12 passes` | NV12 | §6 |
| NV12 encode — chroma | 3D (DIRECT) | 1 | 960×540 | `~0.0005` | `~0.03` | `nv12 passes` | NV12 | §6 |
| NV12, both passes together | 3D (DIRECT) | 2 | 1080p + 960×540 | `0.0023` | `0.14` | `encode` | NV12 | GPU timestamps; 0.014 % of a 16.67 ms frame |
| NV12 plane copy-out, twice | DIRECT, copy | 2 copies | 2.07 + 0.52 MB | not timestamped | — | `readbacks` | NV12 | not a pass |
| NV12 map + padded-row memcpy | CPU | 1 | 3.11 MB | — | — | — | NV12 | 1920 → 2048 row alignment |
| Source NV12 → BGRA ingest | 3D (DIRECT) | 1 | source size | `0.00` in these rows | 0 | `source nv12` | NV12 | unused in the measured rows |
| Encoder canvas→slot copy | DIRECT, copy | 1 | canvas | `0.8–1.1` (estimate) | `48–66` | `canvas copies` / `slot copies` | NV12 | 16.59 MB transaction; the copy a VP route would add |
| Encoder BGRA→NV12 blit | VideoProcessing (D3D11) | 1 | output | driver | — | `vp blits` | NV12 | already off 3D |
| Transition mix + 2 scratch | 3D (DIRECT) | 3 while a transition plays | canvas | `~0.01`/pass (NV12); `0.013–0.017` per frame (fx) | — | `compose passes` (+2) | fx · NV12 | §4 |
| Damage tiles | 3D (DIRECT) | within the compose | damaged tiles | `0.01` (measured `main canvas`) | `0.6` | `compose passes` | NV12 | |
| Multiview sheet | 3D (DIRECT) | 1 | 1440×810 (9 cells); `0.020 ms`/sheet @30 | `0.02` @30 | `0.6` | `compose passes` | fx · NV12 | 9-cell sheet |
| Shared-slot restore | 3D (DIRECT) | 1 | 0 pixels | `~0` | `~0` | — | NV12 | barrier bookkeeping |
| HDR tone-map | capture's own D3D11 device | 1 per captured frame | scRGB→BGRA | capture-side | — | — | NV12 | not the compositor's |
| egui UI pass | 3D (app UI pass) | 1 per redraw | window, 3.50 Mpx | `0.0707` @15/s; `0.032` fill-only; bench `0.028–0.034` | `1.06` idle / `3.0` @42 | `ui` | UI | §7 |
| UI vertex + index upload | copy + CPU | 1 | 419 KiB | `~0.02` CPU memcpy | — | not in `ui` | UI | 6.3 MB/s @15/s, 17.6 MB/s @42/s |
| DWM composite | 3D, another process | 1 per present | window | `0.03` (proxy) | `0.45` @15 presents/s, `1.3` @42 | none | UI | §7.6 |

### 2.3 Pass counts by bench row (filters)

A "filter group" is one layer's chain; `G` = filtered layers. Compose is at 1280×720 (preview-only) or
1920×1080 (`FERROUS_BENCH_PREVIEW_WIDTH=1920`, the same size an output would force). Every row here:
`filter passes == G`, `compose passes == 1`.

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

**Passes per frame: 2 / 4 / 7 for 1 / 3 / 6 filter groups.** The count is identical at preview size and
at 1080p; only the pixels per pass change (2.25×), because the composite follows the compose size while
**every filter pass runs at the layer's own size**. A 1080p game layer therefore filters 1080p even when
the dock composes at 720p.

`compose GPU` is the **composite only**: `k-identity6` (six layers, identity chains) reads 0.084 and
`g-layers6-720` (the same six layers, six real chains) reads 0.078 — six 1080p filter passes sit inside
the repeat spread of that sample. That is why the column says only "how many full-canvas draws went
through the composite" (2 draws 0.007–0.012, 4 draws 0.034–0.036, 7 draws 0.078–0.084), and why the
per-pass figure comes from the chain timing test instead.

The 4-draw and 7-draw rows also price the layers themselves: the 7-draw rows read 0.078–0.084 ms/frame
against `light`'s 3 draws at 0.020, i.e. **≈0.012–0.015 ms/frame per extra full-canvas area-sampled
layer** (≈0.7–0.9 ms/s at 60 fps, derived).

### 2.4 What fuses, and what does not

Fused — consecutive pointwise steps in one chain become **one** pass and one bind group
(`gpufx.rs:583-631`): colour correction, chroma key, LUT, background-removal mask. Measured: 1, 3 and 6
pointwise steps on one layer are all `filter passes 1.00` (`a`/`b`/`c`); with fusion off the same six
steps are `6.00` and create 8 bind groups (`d`). The ignored timing test measures the chain itself at
1080p:

```
3 passes 0.123 / 0.133 ms/frame,  fused 1 pass 0.071 / 0.074 ms/frame  (40–47 % lower)
```

so **fusion is worth ≈0.05–0.06 ms/frame on a 1080p layer**, and each additional pass in the same frame
(a second group, or a second filtered layer) ≈0.028 ms (≈1.7 ms/s at 60 fps).

Not fused, by design:

- **a scroll** is its own pass (it moves which source pixel each output pixel reads);
- **a second distinct LUT or mask** in one chain starts a new pass (one of each is bound per pass);
- **more than 8 steps** in one group starts a new pass (`MAX_FUSED`, `gpufx.rs:17`);
- **two layers never fuse** — `G` chains on `G` layers are `G` passes;
- **two canvases never fuse** — the vertical renderer is a second `GpuCompositor` with its own `Fx` and
  re-plans and re-runs the same chains (`compose_vertical`). Code path, not measured this round; the
  per-canvas saving is the same `G` passes.

### 2.5 Duplication per canvas and per consumer

- **Vertical / studio / projector / multiview sheet**: each is another compositor reading the same
  sources. For a filtered scene that is `G` duplicate filter passes plus a duplicate upload of the
  filtered texture per extra canvas. Siblings already share the `wgpu::Device`; this is what move M2
  (§8) fixes.
- **Transition**: both scenes are gathered and their chains run **again** into the scratch pictures, so
  a filtered scene pays `2×G` filter passes plus the 3 composes while the wipe runs (§4).
- **NV12**: when an in-process encoder *and* an FFmpeg output both need NV12, the picture is converted
  twice (`encode 1.00, output 1.00`). ~0.001 ms of 3D; the E10 sharing is for counter honesty (§6.10).
- **Filter passes and NV12 passes are additive, not the same pass**: the NV12 pass converts the composed
  canvas, the filter pass runs on the layer texture before the composite. Every fx row shows
  `nv12 passes 0.00` (no encoder attached), so nothing in §2.3 double-counts it.

### 2.6 The UI's own frame, step by step

The shell owns exactly one GPU pass: egui's render pass into the swapchain image. Every dock, tab bar,
status bar, mixer strip and meter, the preview texture, the top bar and the glass backdrop are triangles
in that one pass. The window's title bar and frame are DWM's. Order within one eframe frame (eframe 0.37
+ egui-wgpu 0.37):

| # | step | where | engine | in the `ui` probe? | cost basis |
|---|---|---|---|---|---|
| 1 | `Context::run` — layout + paint all panels | app code | CPU | no | **measured** 0.08–0.15 ms/frame for an 11.3k-vertex mix (min of 60) |
| 2 | `egui_ctx.tessellate(shapes)` | eframe `wgpu_integration.rs:822` | CPU | no | included in 1 |
| 3 | glass backdrop mesh build: 1 full-window rect + 3 falloff meshes (363 verts, 600 tris) | `theme.rs:962-1015`, called at `mod.rs:1594` | CPU | no | **measured** 10 µs/frame |
| 4 | texture uploads (`textures_delta.set`) | `winit.rs:566-578` | copy engine | no (before the pair) | **0** with the shared window device (`program preview: 0.0 uploads/s`) |
| 5 | vertex + index upload: whole buffer rewritten every pass | `renderer.rs:1015-1095` | copy engine + CPU memcpy | no | **measured** 419 KiB/pass → 6.3 MB/s at 15/s, 17.6 MB/s at 42/s |
| 6 | acquire the swapchain image | `winit.rs:594-601` | CPU wait on DXGI | no | measured by eframe as `vsync_sec`, then discarded (`wgpu_integration.rs:901`) |
| 7 | **the egui render pass**: clear + all triangles + backdrop + preview quad | `winit.rs:684-748` | **3D** | **yes** | **measured** 0.0707 ms/pass at 15/s (`ui` 1.06 ms/s) |
| 8 | `queue.submit` | `winit.rs:756-764` | CPU | no | — |
| 9 | `queue.present` — DXGI flip `Present(1,0)`, 3 buffers | `winit.rs:786-793` | **not 3D**: a queue op | no | 0 shader work; the *scheduled* footprint is not execution |
| 10 | DWM composites the new window frame onto the desktop | `dwm.exe` | **3D, another process** | no | **not measurable from inside**; proxy 0.03 ms/present |

Row 7 is the only 3D row the app owns. Rows 1–3 are CPU, rows 4–5 are the copy engine, row 9 is a queue
operation, row 10 is real 3D work in another process and therefore outside both `gpu busy` and `ui`.

What cannot be measured from inside the app, at all: **DWM's composite** of the window; **the flip present
itself** (no pass to bracket; eframe measures the acquire wait and throws it away); the **scanout/
bandwidth** side of a presented frame (the buffer ceasing to be L2-resident is why the pass measures
cheap and the frame is not free); and **anything about the game's frames** delayed by the app's presents
— scheduling latency, not utilisation, which is what Task Manager's GPU graph reports.

---

## 3. Work that cannot change a pixel — already free, measured at zero

### 3.1 Identity filters

`GpuFilter::is_identity` knows a colour step at zero, a scroll of 0 px, a LUT at amount ≤ 0; `plan()`
drops them before they can become a prefix key or a pass, and `groups()` drops them again. There is a
unit test (`identity_filters_run_no_pass_and_match_the_plain_layer`). Measured: six layers whose chains
are untouched defaults report **`filter passes 0.00`** (`k-identity6`) while still drawing all seven
layers — the picture is the unfiltered picture and no pass was recorded.

**Asymmetry worth knowing:** the CPU fallback (`VideoFilterChain::run`) applies every enabled step,
identity or not, so `N` untouched filters on the CPU compositor are `N` full-frame copies. CPU cost, not
3D — recorded so the two paths are not assumed identical.

### 3.2 A filtered layer that is fully offscreen

`layer_draws` rejects a layer whose box (circle-bounded when rotated) misses the canvas, and `keys[i]` is
`None` for it, so there is **no upload, no NV12 conversion, no filter pass and no bind group**. Measured:
six filtered full-canvas layers moved to (−4096, −4096) report **`filter passes 0.00`**, `layer draws
1.00`, and 8 MB of source VRAM instead of 48 MB (`l-offscreen6`).

### 3.3 A still filtered layer — free by the static prefix

`u-under6-720`: six layers, six chains, five of them still, below the moving box → **`filter passes
1.00`** (only the box), `layer draws 2.00`, against 6.00/7.00 for the same six chains made dynamic. The
prefix bakes the filtered picture once per build and is drawn as one quad.

### 3.4 The gap: occlusion

There is no coverage/occlusion test in the compositor's `layer_draws` or `prefix_plan`; the only culls
are size, opacity ≤ 0, scale ≤ 0 and the canvas box. A filtered layer **completely covered by an opaque
layer above it** still uploads, filters and draws. `l-offscreen6` is the proof that the machinery for a
free cull exists and yields exactly 0 passes; the occlusion predicate does not exist. Not measured — the
bench has no "fully covered" row. It is move M1 in §8 and the only remaining zero-pixel work in this
inventory.

### 3.5 The two honest rescale passes

- **the preview rescale** — when the compose size ≠ the dock size the compositor draws one extra pass at
  dock size and, when the shell takes pixels instead of a ring texture, maps a BGRA buffer of the same
  size. It is **not counted** in `compose passes`, which is why `luma` (1080p canvas, 1280 dock) shows
  `compose 3.00` with 1.00 BGRA read-back while `light` (720p canvas, 1280 dock) shows 1.00 composes with
  none. **A 720p dock under a 1080p canvas costs one extra pass per frame, outside the compose counters.**
- **the multiview tile pass** — per-cell downsample of a composed scene, 9 cells in one sheet pass at
  0.020 ms/sheet (30 fps) measured in the audit.

Neither can be dropped: each is the consumer's own picture. Both are candidates for the *video* engine
(§5, §6), not for deletion.

---

## 4. Transitions

Measured, uncontended:

| row | transition | compose | composes/frame | draws | compose GPU | bgra read-backs |
|---|---|---:|---:|---:|---:|---:|
| `m-light` | none configured | 1280×720 | 1.00 | 3.00 | 0.020 | 0.00 |
| `n-luma-play` | 400 ms luma wipe, playing | 1920×1080 | **3.00** | 7.00 | 0.013 | 1.00 |
| `o-luma-idle` | **the same wipe configured, never played** | 1280×720 | **1.00** | 3.00 | 0.019 | 0.00 |

The three composes are the two scene pictures into scratch textures plus one mix pass; each `draw_scratch`
counts a compose. The mask is `mask uploads 0.00` per frame — the luma map is uploaded once per map
version, not per frame.

`o-luma-idle` is the answer to "is it 3 composes when merely configured": **no.** A transition only
becomes `ActiveTransition` when the programme scene *changes* and `duration_frames(cfg, fps)` is `Some`,
which is `None` for a cut and for a 0 ms duration; configured-and-idle is pass-identical to `light`.
Idle is also unaffected: `light` still composes 1.00/frame, and the still-cursor path does not hold the
gate off.

Two costs ride along with a *playing* transition:

- the canvas is forced to base size (1080p here, `force_base` includes a transition consumer), so a 720p
  dock pays the preview rescale pass and one BGRA read-back per transition frame;
- both scenes are gathered and **their filter chains run again** into the scratch pictures, so a filtered
  scene pays **2×G filter passes** plus the 3 composes while the wipe runs.

Arithmetic for the event: 400 ms at 60 fps = 24 frames, 2 extra composes each = 48 extra composes per
transition ≈ **0.2–0.6 ms of GPU for the whole event** at the measured 0.013–0.017 ms/frame. It is a
rounding error; the transition is not a 3D-engine item.

---

## 5. Scaling: could a `VideoProcessorBlt` do the area-average?

**First, there is no pass to move.** The area-average is a branch inside the composite fragment shader:
`r = max(|∂uv/∂x|·dims, |∂uv/∂y|·dims)`; at `r ≤ 1.25` it is one bilinear tap, above that an `n×n` grid
with `n = ceil(r)` capped at 8 (4 taps at 2:1, 9 at 3:1, 16 at 4:1), premultiplied so edges do not
bleed. Moving it to the video engine means either

- composing at source size and blitting the canvas down — **+1 full-canvas pass and a canvas-sized
  intermediate**, strictly worse than the taps it removes; or
- a per-source pre-scale (`VideoProcessorBlt` into a canvas-sized texture, once per new source frame,
  cached), then a 1:1 composite. That is a real design: one blit per source frame instead of `N` taps
  per *compose*, and it pays off exactly when one source lands on several canvases (program + vertical +
  studio + a 9-tile sheet each sample the same 1080p game layer every frame).

**Quality, measured.** The same question — area-average vs a single bilinear tap — was measured for the
output scaler in Q1 (`GPU-BUDGET.md`, the `nv12_scale_bench`/`nv12_scale_dump` runs): 4K→720p, text
scene, Y PSNR against an anti-aliased Lanczos-3 reference **20.63 dB (tap) → 30.90 dB (area)**; 1-px
line-pair Y stdev **109.5 → 36.5**; the aliased tap's encode **1427 KB vs 951 KB** at the same settings;
and the 2:1 control is **bit-identical** because the area path resolves to the tap at ≤2:1. The Q1
change itself cost **+0.113 ms/frame at 3:1** (0.7 % of a 16.7 ms frame) — the taps are cheap; the
quality they buy is large.

So: **at ≤2:1 a `VideoProcessorBlt` is defensible** (the 3D path is a bilinear tap there too). **Beyond
2:1 the closest measured instance of the same swap — the output scaler at 3:1 — costs ~10 dB of Y PSNR
on high-frequency content**, and the encoder's VP is configured with `SetStreamAutoProcessingMode(false)`
and **no** `VideoProcessorSetStreamFilter` call, i.e. the driver's default linear filter — it is not
asking for a wider kernel. A VP-based move therefore needs either a
`VideoProcessorSetStreamFilter(..., FILTER_MODE_CUBIC)` trial or an SSIM/VMAF gate on real content, and it
is a **picture change**, the same class the E2 note flags in reverse ("those are different filters, so
this is a picture change").

**Do not use the 3.57 dB for this.** L3's +3.57 dB is the GPU full-chroma **NV12** pass against the old
CPU BGRA box scale at 4:4:4, 1080p→720p (`LINK-QUALITY-MEASURED.md`): it compares two *NV12 link* paths,
not two layer scalers. Its direction survives; the number does not transfer. (The NV12 lane says the same
thing from the other direction, §6.7.)

**Verdict: no move.** A shrunk full-canvas layer costs ≈0.015 ms/frame in the composite, less than one
filter pass; the only variant worth designing is the shared pre-scale for multi-canvas scenes (M2), and
that is a cache, not an engine hand-off.

---

## 6. The NV12 / format-conversion path: can it leave the 3D engine?

**The question.** While a game runs, the 3D engine is what the game saturates; the video engine
(`VideoProcessorBlt`, NVENC, decode) and the copy engine are idle. The app already uses the D3D11 video
processor for the in-process encoder's canvas→slot conversion. The compositor's **NV12 pass** — the two
3D render passes that feed FFmpeg outputs and the JPEG Link — is still a 3D pass. Can it move?

**Short answer: no.** The NV12 pass is **2 3D passes costing 0.0023 ms/frame at 1080p (0.14 ms/s)** and
that is not where the money is. The expensive half of the path is the **read-back to CPU** (3.11 MB/frame
of copy plus a padded-row memcpy) that exists because every consumer of that pass is a **CPU byte
buffer** (`VideoFrame.nv12: Arc<Vec<u8>>`). A `VideoProcessorBlt` cannot remove the read-back, and it
cannot read the D3D12 canvas at all: the VP takes D3D11 input views, so the first step of the move is a
**full-canvas D3D12→D3D11 copy (8.29 MB/frame at 1080p)** — the exact copy the encoder path already pays.
Net: two 0.001 ms passes out, one ~0.8–1.1 ms copy plus a cross-device fence in. **NO-GO.** The
profitable move for an FFmpeg output is to stop needing CPU planes at all (the in-process NVENC path),
not to convert on a different engine.

### 6.1 One DIRECT queue

`wgpu` submits **everything** to one D3D12 DIRECT queue (one `queue.submit` per frame). There is no wgpu
copy queue, so `copy_texture_to_buffer` and the render passes are both recorded on the 3D/DIRECT queue
and both count as `engtype_3D`. The only real off-3D engine in the tree is the D3D11 video processor in
`ferrous-nvenc` and the link decoder's VP.

The NV12 pass writes two `R8Unorm`/`Rg8Unorm` textures, then, inside the same command encoder,
`copy_texture_to_buffer` copies both planes into `MAP_READ` buffers. Those two copies are **not render
work** and **not** in the pass timestamp. The render thread then maps both buffers and, because
`bytes_per_row` is 256-aligned (1920 → 2048), the row-by-row `memcpy` copies **3.11 MB per frame on the
CPU**. The `Arc<Vec<u8>>` is what `Output::push_frame` hands to the FFmpeg writer thread.

**So of the whole path, only ~2.3 µs/frame is 3D render work; ~3.11 MB of copy + 3.11 MB of CPU memcpy is
the read-back; the rest is FFmpeg.** It is idle whenever no consumer needs NV12 on that frame
(`plan_nv12` returns `Off`, `set_nv12(false)` stops the pass from being recorded at all).

### 6.2 Measured: `encode-mixed` vs `encode`

`encode-mixed` is 1080p canvas, one in-process NVENC recording **and** one FFmpeg NVENC destination at
1080p — the only bench row that produces the compositor's NV12 pass with a hardware FFmpeg destination.
It also carries the in-process recording; the `encode` row (same fabric, no FFmpeg destination) is the
control that isolates the pass and its read-back.

```
pipe/frame: compose 1920x1080, nv12 passes 2.00, readbacks 2.00 (bgra 0.00), canvas copies 1.00,
            slot copies 1.00, vp blits 1.00, sessions 1, vram 96 MB (encoder 24 / nv12 45) + canvas 11 MB
nv12 consumers/frame: encode 1.00, output 1.00, preview 0.00
| GPU per pass: main canvas 0.0122 ms x300, compose total 0.6183 ms x300,
                NV12 conversion (main) 0.0023 ms x300
```

`NV12 conversion (main)` is the sum of **both** passes (luma + chroma) for one converted frame, from GPU
timestamp queries around the two render passes. At 60 fps that is **0.14 ms/s**, **0.014 % of a
16.67 ms frame**.

For scale, in the same row: the single **compose** pass is `0.0122 ms` and the **whole command stream**
(`compose total`, which brackets the compose, the copies between them and the encoder feed) is
`0.6183 ms`. The control row `encode` — the same 1080p canvas and the same in-process encoder, but no
FFmpeg destination, `nv12 consumers: encode 1.00, output 0.00` — is `main canvas 0.0061 ms`,
`compose total 0.343–0.392 ms`. So the pass is ~0.4 % of its own row's GPU command stream, and the copies
around it are two orders of magnitude larger.

The engine's own aggregate says the same thing twice: that row's `gpu busy` is
`37.09 ms/s (ui 0.00, compose 0.73, encode 0.14, other 36.22)`, where `encode` is exactly
`gpu[3]+gpu[4]` — the NV12 pass timestamp — i.e. **0.14 ms/s of a 37.09 ms/s stream**, and `other`
(36.22 ms/s) is the copies, the presents and the read-back submission. The `compose total` difference
between the two rows (0.23–0.28 ms) **bounds** what the plane copies add on the GPU side; it is an upper
bound, not an attribution, because the second row also carries a second consumer and the box was
contended — the outstanding per-engine A/B (§11.1) is the clean comparison.

### 6.3 The 4K column

The pass writes `nv12_size()`, not the canvas size: `Nv12Plan::Scaled` makes it write the *output* size
and sample the canvas by that grid (`plan_nv12`, `set_nv12_size`).

| canvas → output | pass size | relative 3D cost |
|---|---|---|
| 1080p → 1080p | 1920×1080 | 1× — **measured 0.0023 ms/frame, 0.14 ms/s** |
| 4K → 1080p (E2's normal shape) | **1920×1080** | **1×** — same as measured, samples a 4K texture |
| 4K → 4K | 3840×2160 | ~4× (fill-bound; 2160p = 4 × 1080p pixels) ⇒ **~0.009 ms/frame, ~0.55 ms/s** |

The 4K→4K row is a **derivation, not a run**: no bench row produces a 4K canvas with a 4K NV12-taking
output (`4k` records with `libx264`, which is I420, and `encode4k` feeds everything through the
in-process encoder, `nv12 passes 0.00`). The derivation is fair because both passes are fill-bound (one
quad, one bilinear sample, write the plane), the same reason `compose GPU` scales with composed area.

### 6.4 It cannot start from the canvas — the VP takes D3D11 input views

`Conversions::new` builds the BGRA slots as **D3D11** textures, shares them through NT handles, opens
them on the D3D12 device, and creates the VP input views from the *D3D11* texture. The video processor
only ever sees `ID3D11Texture2D`. The compositor's canvas is a **wgpu/D3D12** texture
(`CANVAS_FORMAT = Bgra8Unorm`).

So a VP blit "from the canvas" begins with `copy_texture_to_texture` canvas → shared BGRA slot — the copy
`feed_encoders` already records for the encoder (`slot copies 1.00`). That copy is estimated at
**0.8–1.1 ms/frame at 1080p** (a 16.59 MB transaction). The move would therefore *add* ~0.8–1.1 ms of
3D-queue copy to remove **0.0023 ms** of render passes. There is no version of this that is GPU-cheaper on
this architecture; making the canvas itself a shared D3D12 texture that D3D11 can open is possible in
principle, but it is a canvas-allocation change (wgpu `texture_from_raw` + a hand-made shared allocation)
with a device-lifetime blast radius, and it still would not remove §6.5.

### 6.5 The consumer is CPU; the read-back survives the move

Every consumer of the compositor's NV12 pass is a byte buffer:

- `VideoFrame.nv12: Option<Arc<Vec<u8>>>` (written at `gpu.rs:8479-8481`);
- `convert::ready_made` matches it **by length** — a GPU-resident frame with no CPU pixels is dropped,
  not converted;
- `Output::push_frame` clones the frame onto the FFmpeg writer's channel;
- the JPEG Link sender takes `f.nv12` and encodes it in-process.

A `VideoProcessorBlt` writes an **NV12 texture**, so it replaces only the two render passes. The
`copy_texture_to_buffer` + map + memcpy still has to happen, now from a D3D11 texture (a D3D11 staging
copy instead of wgpu's) — the same two plane copies, plus a fence from the D3D12 canvas copy to the D3D11
blit and another from the blit to the CPU map. **Blocked by the consumer's contract, not by the engine.**

### 6.6 Formats: NV12 out is proven, but the pass is not only video NV12

`DXGI_FORMAT_NV12` as a VP **output** already works on this driver — that is the encoder ring, and
`mfmedia.rs:414-415` checks both `NV12` and `BGRA` with `CheckVideoProcessorFormat`. So "NV12 as a VP
output" is not a blocker.

What the pass *also* does, and the VP cannot:

- **JPEG's YCbCr (BT.601 full range)** — `set_nv12_jfif` swaps the shader's constants. A VP would need
  `DXGI_COLOR_SPACE_YCBCR_FULL_G22_LEFT_P601` instead of `..._STUDIO_G22_LEFT_P709`; one VP has one
  output colour space, so a frame serving both a video output and a JPEG link (today: video wins and the
  link falls back) would need **two** VPs and two blits.
- **4:4:4 full-resolution chroma for a 4:4:4 JPEG link** — `set_nv12_chroma(true)` renders `Rg8` at full
  size. NV12 is 4:2:0 by definition; a VP can emit AYUV/Y416, but then the link's "bytes are NV12" length
  check and the JPEG encoder's layout both change. That is the L3 path that made JPEG links 70 % cheaper
  in CPU, and it is the one place the pass earns its keep.

### 6.7 Colour space and quality: nominally identical, unproven

Both converters are told the same model:

| | matrix/range | source |
|---|---|---|
| VP (encoder path) | `RGB_FULL_G22_NONE_P709` → `YCBCR_STUDIO_G22_LEFT_P709` | `fabric.rs:553-554` |
| shader (`Nv12Pass`) | BT.709 `KR/KG/KB = 0.2126/0.7152/0.0722`, `YOFF 16`, `YSCALE 219`, `CSCALE 224` | `gpu.rs:9272`, `:9087`, `:9243-9251` |
| FFmpeg output is told | `-color_range tv -colorspace bt709` | `ferrous-output/src/lib.rs:586-595` |

So the *colour model* matches. The differences that remain are fixed-point vs float rounding (≤1 code
value), **chroma siting** (the shader sites chroma at the 2×2 block centre; the VP's filter and siting are
driver-defined), no `chromaLocInfoPresentFlag` signalled in either case, and the scaler (VP driver scaler
vs the 3D bilinear/area pass). A VP-vs-shader claim needs the four-test bar in `nv12/ANALYSIS.md` §4
(SSIM ≥ 0.9995, VMAF ≥ 99.5, |ΔY/Cb/Cr| ≤ 1, chroma-siting within 0.25 sample, and a plane-level unit
test).

On L3's **3.57 dB** (+0.49 dB at 4:2:0): it is *GPU full-chroma pass vs a CPU box-scaled path* at 4:4:4,
evidence that the **shader is worth keeping over the CPU alternative**, not evidence about the VP. It
does not transfer in either direction (the fx lane says the same in §5).

### 6.8 L10 is a reason the move is expensive, not a precedent

L10's win was to blit the video processor **straight into the ring slot** instead of into a scratch then
`CopyResource`, because the consumer was a GPU encoder that reads the slot. Here the consumer is the CPU:
today's pass writes private textures and copies them out **in the same command encoder**, with the
read-back buffers owned by the slot and mapped in the same submit. There is no ring, no fence and no
lifetime problem to solve. A VP route *imports* L10's machinery — a claimable slot, a `resolved`/`free`
fence pair, the non-blocking claim and the repeat-last-picture miss policy — to protect a surface that is
read once, immediately, by the same thread's next map.

Corroboration in the tree: `begin_slot_compose` already refuses to compose into the encoder slot when
`want_nv12` is set, i.e. the compositor treats "needs NV12" and "encoder slot" as mutually exclusive
today.

### 6.9 Verdict

| | |
|---|---|
| 3D removed | 2 passes, **0.0023 ms/frame at 1080p** (0.009 ms at 4K→4K) |
| 3D added | 1 canvas→BGRA `copy_texture_to_texture`, ~0.8–1.1 ms/frame at 1080p |
| Video engine added | 1 `VideoProcessorBlt` (cheap, the video engine is idle — but not the constraint) |
| Read-back | unchanged (still 2 plane copies + map + 3.11 MB CPU memcpy) |
| New machinery | a D3D11 slot ring + 2 fences for a surface read once |
| Quality | ≥1 code value risk, driver-defined siting and scaling; unproven |
| **Go/no-go** | **NO-GO** — net 3D cost rises by ~350–500×, and the expensive half is untouched |

### 6.10 What actually costs, and the change that would pay

Per converted frame at 1080p:

| term | engine | cost |
|---|---|---|
| 2 render passes | 3D | **0.0023 ms measured** |
| 2 plane copies to `MAP_READ` | DIRECT (copy command) | not timed; 3.11 MB moved |
| 2 buffer maps + padded-row memcpy | CPU | 3.11 MB memcpy |
| frame clone + channel + FFmpeg stdin write | CPU (writer thread) | 3.11 MB write to a pipe |
| FFmpeg NVENC's own conversion/upload | FFmpeg process | — |

For comparison, the **BGRA** path it replaced (still used whenever a software encoder or a BGRA consumer
is attached — `4k`, which records with `libx264`: `nv12 passes 0.00`, `readbacks 2.01 (bgra 1.00)`) reads
back **8.29 MB** and runs `convert.rs` on the CPU: P1-1/L3 already removed 5.18 MB/frame and a full-frame
CPU conversion from the common case. Moving the *conversion* to the video engine would not move any of
the remaining bytes, because their destination is a pipe.

The change that would remove the read-back is **not** an engine choice: feed the output from the
**in-process encoder** instead of an FFmpeg child, where the NV12 surface stays a GPU texture and NVENC
reads it directly (`vp blits 1.00`; the in-process encoder never reads a picture back — in
`encode-mixed` both `readbacks` are the preview and the NV12 picture, `bgra 0.00`). That is the E10
direction in `AUDIT-ENCODE-OUTPUT.md` §E10, a product/packaging decision (FFmpeg destinations vs
in-process sessions), not a render-lane one.

Cheap within-3D options, for completeness:

- **P3-4 (NV12 MRT)**: Y and UV in one pass with two attachments, sampling the canvas once —
  `nv12 passes 2.00 → 1.00`. Removes ~0.001 ms/frame. Legal under `GPU-BUDGET.md` (fewer passes), but
  the win is noise.
- **E10 sharing**: when an in-process encoder *and* an FFmpeg output both need NV12, the picture is
  converted twice. Sharing removes the second conversion — again ~0.001 ms of 3D, and it needs the
  fenced NV12 ring the E10 design describes. Worth doing for the *counter* honesty, not the GPU time.

### 6.11 The other conversions (not moves)

- **BGRA→I420 for software encoders** — not 3D (CPU, `convert.rs`), 0 3D passes: `encoder_pix_fmt` gives
  `yuv420p` for `libx264`, so `gpu_nv12_applies` is false and the frame is read back as **BGRA
  (8.29 MB)** and converted on the CPU. Not applicable to this question.
- **HDR tone-map** — capture's own D3D11 device, 0 in the compositor; a tone curve is not a VP
  colour-space matrix, and the canvas is BGRA8 SDR by design. Not applicable.
- **Transition mix, damage tiles, multiview sheet, filters, vertical/studio composes, cursor** — 1–3
  passes, but these **composite/blend**; a video processor cannot sample-and-blend N layers. Excluded:
  not format changes.
- **Shared-slot restore** — zero pixels (barrier bookkeeping). Nothing to move.
- **Source NV12 → BGRA** (`texture_for_nv12`) — 1 pass, `0.00` per frame in every row measured; ~0.07
  ms/s per 1080p NV12 source if it were hot (half the pixels of the pair above). The planes arrive as CPU
  bytes and must be uploaded either way; `mfmedia`/`mfcam` already use a VP on the capture device. Revisit
  only if a CPU-side NV12 source becomes common.
- **Preview downscale** — 1 pass, `~0.6 ms/s` (NV12 estimate; `0.01 ms`). The destination is the
  shared-ring D3D12 texture the Qt side imports; a VP writes D3D11. No-go, and §10 D1 prices it.

Only the NV12 pair, the source-NV12 ingest and the preview are format/scale passes, and the biggest is
still under 1 ms/s.

---

## 7. The UI and the present

### 7.1 The answer

**The UI's own 3D execution is about 1.1 ms per second of wall clock at 15 redraws/s (measured by the
app's own probe), and about 3.0 ms/s while interacting at 42/s.** That is 49 % of the app's whole
instrumented GPU time (`gpu busy` 2.17 ms/s) at idle and ~70 % of it while interacting — the rest is the
canvas compose. It is a *small* number: 0.1–0.3 % of one 3D engine.

**DWM's composition of the same window is the other half and it is not in any app counter.** Its shape is
one full-window read+write per present, measured at the same size as 0.03 ms (a proxy, §7.6), i.e.
~0.5 ms/s at 15 presents/s. So the UI+present 3D footprint is **≈1.5 ms/s idle, ≈4.2 ms/s interacting** —
of which a quarter to a third happens in `dwm.exe`, on the game's engine, where no pass counter can see
it.

**Redraws and pixels both matter, and neither alone is the lever.** A pass costs
`~1.5 µs + ~9 µs per megapixel` (measured, §7.2). The window is 3.5 Mpx, so one redraw is ~0.032 ms; at
15/s that is 0.5 ms/s of pure fill and the rest of the app's 0.071 ms/pass is geometry and texture reads.
Halving the window area halves it; halving the redraw count halves it. The redraw count is the cheaper
lever because **most of the redraws do not need the UI to change at all** (§7.3).

**How little can it be:** the UI's own contribution can fall from 1.06 ms/s to ~0.05–0.1 ms/s by drawing
the preview on its own surface. Absent that architecture change, the realistic floor is ~0.5 ms/s (the
preview's 15 presents a second, which the user asked for) plus whatever the UI itself needs to redraw,
which for a still layout is ~1 Hz.

| | today (measured/derived) | floor (derived) |
|---|---|---|
| UI pass, 15 redraws/s | 1.06 ms/s | ~0.05 ms/s (UI at its own rate) |
| UI pass, 42 redraws/s | 3.0 ms/s | ~1.2 ms/s (input-driven redraws only, minus preview) |
| DWM composite of the window | 0.3–0.5 ms/s | ~0.2–0.4 ms/s (preview-sized) |
| present (queue op, no shader) | 0 execute | 0 |
| tessellation (CPU, not 3D) | 1.2–2.3 ms/s | ~0 |

### 7.2 The cost model, measured

`tools/ui3d-bench` tessellates a shape mix into an offscreen target the size of the window and times a
batch of 300 passes with one encoder-level timestamp pair (fastest of three batches). Timestamps written
*inside* a pass were tried first and discarded: on this driver four full-window layers timed the same as
one, i.e. the query landed at a pass boundary. The batch is 3–25 ms long, so clock granularity is
irrelevant.

**Measured, mean per pass (ms), 2640 MHz:**

| case | 2560×1369 (3.50 Mpx) | 1278×1360 (1.74) | 1920×1080 (2.07) |
|---|---|---|---|
| empty pass (`LoadOp::Load`, nothing drawn) | ~0.000 | ~0.000 | ~0.000 |
| pass floor: clear + setup | 0.008–0.012 | 0.0014 | 0.0019 |
| + glass backdrop (bg rect + 3 blob meshes, 363 verts) | 0.0074–0.0080 | 0.0014 | 0.0019 |
| + chrome stand-in: 11 306 verts / 47 079 indices / ~200 draws | 0.029 | 0.0134 | 0.0165 |
| full glass frame (backdrop + chrome + preview quad) | 0.028–0.034 | 0.011–0.017 | 0.016–0.019 |
| a single full-window **textured** quad (14 MB read + 14 MB write) | 0.034–0.038 | 0.017 | 0.023–0.025 |
| 20 full-window blended **solid** quads | 0.0074 (no change) | — | — |

Three facts follow, and they are the whole model:

1. **The pass floor scales with pixels**, ~2.5–3.5 µs/Mpx at this size (0.008–0.012 ms for 3.5 Mpx;
   0.0014–0.0019 for the smaller sizes). This is the clear plus the pass's fixed cost — what a redraw
   costs before a single widget is drawn.
2. **Constant-colour fill is effectively free on this GPU up to 20 full-window layers.** The target is
   14 MB and the card has 64 MB of L2, so the backdrop's and the panels' solid fills stay cache-resident:
   20 overlapping full-window solid quads did not move the measurement, and the backdrop's four shapes
   cost less than the bare clear (the driver merges a full-window overwrite into the clear). This does
   **not** mean fill is free under contention — it means the app's constant fills are not what the 3D
   engine spends, and that a change which trades constant fill for texture reads can make the pass
   *more* expensive (§7.5).
3. **What does cost is texture reads and draw calls.** A full-window textured quad (the preview at full
   width, or DWM's composite) costs ~0.025 ms at 2560×1369 (~1.8 µs/MB of texture read), and the
   11.3k-vertex/~200-draw chrome mix costs ~0.02 ms above the floor (~1 µs per 1k vertices, dominated by
   per-mesh draw and scissor setup, not pixels).

**The app's own number agrees.** `ui` = 1.06 ms/s at 15 redraws/s ⇒ **0.0707 ms/pass**. The bench says
floor (0.010) + chrome (0.020) + a full-window preview texture (0.025) + backdrop (≈0) ≈ 0.055 ms, and
the real shell has more text, icicle-shaped icons and KDDW tab bars than the stand-in, so 0.071 is the
right order and the right magnitude. Reproducing it exactly needs the real UI, i.e. one
`FERROUS_PERF_LOG=1` run.

**Per-pass upload** (copy engine, outside the probe): 419 KiB of vertex+index for the 11.3k-vertex mix —
6.3 MB/s at 15 redraws/s, 17.6 MB/s at 42. That is 1 % of a copy engine's bandwidth and a ~0.02 ms CPU
memcpy; it is not a lever, but it is why "the pass" is not the same as "the frame".

**Tessellation** (CPU): 0.08–0.15 ms/frame for the same mix (min of 60 warm frames; the box was under
heavy load from other builds, so the mean is useless). At 15/s that is 1.2–2.3 ms/s of UI thread; at
42/s, 3.8–6.3 ms/s. It is not 3D, but it is the cost of *any* redraw, and it is what a cached-tessellation
change would remove.

### 7.3 What drives redraws, and which need the UI to change

| driver | rate | what actually changed | needs, in principle |
|---|---|---|---|
| preview publication | **15/s idle** | the picture in the preview pane only | the preview texture to be presented; **not a UI change** |
| pointer poll (50 ms) | ≤20/s | hover state / nothing | full UI (hit tests are whole-frame) |
| **tooltip "pointer moving" re-check** (1/60 s) | **60/s while the pointer moves over any tooltipped widget** | nothing at all — it exists so a frame arrives after the pointer *stops* | nothing; it is a deadline |
| mixer meters (33 ms) | ≤30/s while a bar moves | the mixer dock's meter fills | the mixer only |
| mixer edge wake, limiter, Eric, toasts | 16–100 ms | local widgets | local |
| idle tick / 1 Hz floor | 1/s | clocks, status text | full UI |

At 00:59:22 the log's causes were `tooltip.rs:440 | mod.rs:1227 | frame.rs:207` at 42.4/s, so the
interactive rate is a mix of the pointer poll, the mixer and the 60 Hz tooltip re-check; the only source
that is unconditional while the pointer moves over the UI is the tooltip re-check.

**Can egui redraw only the image widget? No.** egui has no damage tracking and no partial redraw: one
`Context::run` rebuilds every panel's shape list, one `tessellate` walks all of them, and one render pass
covers the whole window with `LoadOp::Clear`. The only per-region API is
`Context::request_repaint_of(ViewportId)` — per *viewport*, not per rectangle. Nothing in the frame can
say "only the preview rect changed".

What it would take, in ascending order of work:

1. **Present without re-running the UI.** Cache the tessellated output and re-encode the same pass when
   nothing but the preview texture changed. Saves the CPU (layout + tessellation, 0.08–0.15 ms) but
   **not** the 3D pass or the present — the two items that cost. Not worth it alone.
2. **Draw the preview on its own surface.** A second swapchain on the same HWND/hwnd-level surface
   (DirectComposition visual, or a child HWND) presented by the engine at the preview rate, while the UI
   swapchain presents only when the UI changes. A preview frame then costs a preview-sized present + DWM
   composite instead of a full-window UI pass + full-window composite. This is the only option that
   changes the 3D number materially; it costs airspace work (native child HWNDs always composite above
   QML/egui content) and a present path the shell does not own today.
3. **Lower the preview rate** (the user's `ui.preview_max_fps`, default 30, the owner's 15). The cheapest
   possible lever: 15 → 10 is 33 % fewer preview-driven repaints for a slightly choppier preview.

Related, already correct: the preview drives repaints **only when a live picture is on screen** and only
when the serial actually changed — `preview_is_live()` (a still image/colour/text scene asks for nothing)
and `sync_preview_config`'s `main_px > 0 / vert_px > 0` gate (a closed Preview dock publishes nothing).
So "idle 15/s" is the price of a *visible, live* preview, not of the window being open.

### 7.4 The window: pixels or redraws?

Both, and they multiply: `3D ms/s ≈ redraws/s × (0.0015 + 0.009 × Mpx)` (measured shape, ms).

| | 2560×1369 | 1278×1360 | ratio |
|---|---|---|---|
| pixels | 3.50 Mpx | 1.74 Mpx | 2.01× |
| pass floor | 0.008–0.012 ms | 0.0014 ms | 6–8× |
| full glass frame (bench) | 0.028–0.034 ms | 0.011–0.017 ms | ~2× |
| app probe, per pass | 0.0707 ms | — | — |
| at 15 redraws/s | 1.06 ms/s | ~0.5 ms/s (derived) | 2× |
| at 42 redraws/s | 3.0 ms/s | ~1.4 ms/s (derived) | 2× |

The pass cost is linear in area for the same content (−45 % at 1278×1360, and the bench's `full_glass`
drops from 0.031 to 0.015). The floor does not scale linearly because it is a fixed-plus-area cost at
these sizes. So: **a smaller window is cheaper, proportionally to its area** — but the user chose the
size; **a lower redraw rate is cheaper, proportionally to the rate** — and unlike the size, the rate can
be lowered without the user noticing anything if the redraws were not needed. The purchase order is
therefore: remove unneeded redraws first (free), shrink the drawing second (visible), shrink the window
last (the user's choice).

### 7.5 Glass: three meshes every frame for a static picture — confirmed

`theme::paint_backdrop` is called unconditionally from `FerrousApp::update` and, on the glass profile
(`glass >= 1`, not high-contrast), does per pass:

1. `rect_filled(area, t.bg)` — one opaque full-window quad;
2. for each of `PALETTES[1].blobs` (three: radii 0.50/0.42/0.56 × max(w,h), alphas 77/41/36): builds a
   fresh `egui::Mesh` — 1 centre + 3 rings × 40 = **121 vertices, 200 triangles**, one `Shape::Mesh`.

So **3 meshes + 1 rect, 363 vertices, 600 triangles, 1 830 indices, rebuilt from scratch every pass for
a picture that never changes**. Confirmed in code and reproduced in the bench (identical mesh code).

| term | value | basis |
|---|---|---|
| CPU: mesh build | **10 µs/frame** | measured (200 iterations) |
| CPU: tessellation of the 3 meshes | inside the 0.08–0.15 ms/frame run | measured |
| GPU: fragment area | **2.42 window-areas**: the opaque bg rect (1.00) + the three disks clipped to the window (1.51 + 1.13 + 2.36 Mpx = 1.42 × 3.50 Mpx) — the outer ring is alpha 0 but still rasterised | derived (numeric integration) |
| GPU: measured pass delta | **within noise (≤0.003 ms/pass, i.e. ≤0.045 ms/s at 15/s)** | measured: 20 overwriting full-window solid quads did not move the pass; the backdrop case is *below* the bare clear |
| colour | 1 draw per blob, same pipeline, no texture changes | measured (verts/indices) |

**The obvious "fix" is a measured regression.** `GPU-BUDGET.md` §2 lists U5 ("bake the backdrop, one
textured quad instead of several full-window translucent meshes") as *allowed*. On this GPU the
benchmark says the opposite: a full-window **textured** quad costs **+0.025 ms/pass** (14 MB of texture
read), while the four constant-colour meshes it would replace cost ~0. Baked, the backdrop would add
~0.38 ms/s at 15 redraws/s and ~1.05 ms/s at 42 — and it would add a 14 MB texture. Do not bake it. What
would actually help is not drawing the backdrop's *fill* on a performance profile (U13, already a
documented option), or dropping the opaque full-window rect and letting the pass's clear carry the colour
(~0 measured, so this is housekeeping, not a saving).

### 7.6 The present and DWM: the part with no pass counter

Measured today: `AutoVsync` resolves to DX12 `Fifo`, `Present(1,0)`, `FLIP_DISCARD`, 3 buffers, and wgpu
blocks on DXGI's frame-latency object before each acquire. `egui-wgpu` brackets the acquire and the
present with `Instant` and returns them as `vsync_sec`, which eframe **subtracts from the frame time and
reports nowhere**. So there is no app number for it, by construction.

What it costs, in the two senses that matter:

**(a) Execution.** Close to nothing in the app: a flip present hands the buffer to DXGI; no shader runs.
The execution that *does* happen is DWM's: it reads the new window content (14 MB at 2560×1369), blends
it over the desktop and writes the scanout buffer. The bench measures the same shape on the same GPU (a
full-window textured quad over an opaque base): **0.023–0.038 ms at 2560×1369**, 0.015–0.017 at
1278×1360 — call it **0.03 ms per present**, so **≈0.45 ms/s at 15 presents/s, ≈1.3 ms/s at 42**. This is
a *proxy*: DWM's real pass, its plane assignment and any MPO promotion are in another process, and this is
the one number in this document that must be re-measured with `dwm.exe`'s own GPU-engine counters before
it is quoted as measured.

**(b) Scheduling.** This is what a saturated game actually feels, and it is far larger than the execution.
The Qt shell on the same box, quiet desktop: **3.9 % mean 3D-engine scheduled time with the Preview dock
shown (30 fps ring), 0.0 % with it hidden** (`GPU-BUDGET.md` §5). 3.9 % of a second = 39 ms/s over 30
presents = **~1.3 ms of 3D time *scheduled* per present** (estimate: it assumes the whole scheduled share
is present-driven), against 0.03 ms of execution. The rest is waiting on the flip queue/vblank. The egui
shell reads 25–43 % on the same counter for exactly this reason.

Consequences a move has to respect:

- **Fewer presents is the only lever that moves (b).** Lowering the frame rate from 15 to 10 removes a
  third of the scheduled windows; a smaller window removes none of them (execution only).
- **`desired_maximum_frame_latency` 2 → 1** removes one queued present from the scheduled window and
  leaves execution unchanged. It is a product decision (possible judder), and it is the *only* present-
  path lever available without an architecture change.
- **Nothing in the app can measure DWM.** Any claim about the composite must come from
  `\GPU Engine(*)\Utilization Percentage` on `dwm.exe` with the app visible vs hidden, or GPUView.

---

## 8. Ranked moves — one ranking

Ranked by the 3D ms/s each move would remove, using the lanes' own `ms/s` figures. **Read the basis:** the
compositor rows are at 60 fps; the UI rows are at the app's redraw rate (idle 15/s, baseline 1.06 ms/s;
interacting 42/s, baseline 3.0 ms/s), because that is the rate the UI lane measured. Both are ms/s, but
they are not the same load.

| # | move | lane | 3D saved (ms/s) | what it saves (ms/frame) | what it costs (picture / risk) | verdict |
|---:|---|---|---:|---|---|---|
| 1 | **Share one filtered texture across canvases** (M2): key on source frame identity + plan, hand the texture to a sibling compositor on the same device | fx | **12.6** at `G`=6, **4.3** at `G`=1, per extra canvas | 0.21 / 0.07 | picture identical; shared texture must outlive both submits; code path, not measured; a compositor on another device falls back | needs a decision |
| 2 | **Cull a filtered layer that an opaque layer fully covers** (M1) | fx | **4.3** for the first covered layer, **1.7** for each further, plus the composite draw | 0.071 / 0.028, plus 0.012–0.015 | picture identical if the predicate is right; a wrong one hides a layer; cull not measured (no covered row) | do (conservative whitelist + the `l-offscreen6` machinery) |
| 3 | **Filter at the drawn size when a layer is shrunk ≥2:1** (M3) | fx | **≈5** per 4K filtered layer | ≈0.08 | **picture changes** (filter-then-scale ≠ scale-then-filter for chroma key, LUT, gamma); needs SSIM/VMAF or an opt-in | needs a decision |
| 4 | **Give the preview its own surface** so a preview frame presents a preview-sized swapchain instead of re-running the whole UI | UI | **1.5–2.0** interacting; **0.6–0.7** idle, plus 0.1–0.2 DWM | the pass minus the preview quad, 14 preview frames | no visual change; **high risk**: airspace (native child HWND above the UI), a second present path, KDDW/reparent; needs an experiment branch | needs a decision |
| 5 | **Bound the tooltip re-check** `1.0/60.0` → `1.0/20.0` | UI | **1.2** interacting (42 → ~25 redraws/s); 0 idle | 17 fewer redraws/s at 42 | none: the 0.5 s delay cannot tell 20 Hz from 60 Hz; one-line vendor patch, needs a hover A/B | do |
| 6 | **Preview rate 15 → 10 fps** (or adaptive when inactive) | UI | **0.36** (plus ~0.15 DWM) | a third of the presents (15 → 10) | preview motion sampled at 10 fps; a user setting | do |
| 7 | **Trim the UI's geometry** (icon/mesh caches, fewer draw calls): 11.3k verts ⇒ ~0.02 ms/pass at 2560 | UI | **0.3** interacting, **0.1** idle, per 25 % cut | the chrome mix's ~0.02 | none; tedious | do |
| 8 | **Cache the tessellated output** and re-encode when only the preview texture changed | UI | **0** (3D); 1.2–2.3 ms/s of UI-thread CPU at 15/s | 0.08–0.15 CPU | cache invalidation across theme/DPI/resize; does not touch the two costs that matter | do |
| 9 | **Present latency 2 → 1** (`desired_maximum_frame_latency`) | UI | **0 execute**; removes one queued present from the *scheduled* window | — | no visual change, possible judder; product decision | needs a decision |
| 10 | **Compose a transition at the largest consumer's size, not the base** (M4) | fx | 0.3–0.5 ms per transition event (no ms/s stated) | 2.25× on 48 composes | none | no-go (not worth a branch) |
| 11 | **NV12 MRT** (P3-4): Y and UV in one pass, two attachments | NV12 | ~0.001 ms/frame (no ms/s stated) | one NV12 pass | none | no-go (the win is noise) |
| 12 | **Share the NV12 conversion** when an in-process encoder and an FFmpeg output both need it (E10) | NV12 | ~0.001 ms/frame (no ms/s stated) | one duplicate conversion | needs the fenced NV12 ring; product/packaging question | needs a decision |
| 13 | **Move the NV12 pass to the video processor** | NV12 | **removes 0.14**; adds **48–66** of copy | removes 0.0023, adds 0.8–1.1 | unproven quality (≤1 LSB, siting, scaler); two VPs for JPEG + video | **no-go** |
| 14 | **Move source NV12 → BGRA ingest to the VP** | NV12 | **~0.07** per 1080p NV12 source; 0.00/frame today | — | none today; the planes arrive as CPU bytes | **no-go** now |
| 15 | **Bake the glass backdrop into a texture** (U5) | UI | **−0.38** at 15/s, **−1.05** at 42 (it adds 0.025 ms/pass) | — | none; adds a 14 MB texture | **no-go** (measured regression) |
| 16 | **Drop the glass backdrop's full-window rect**; use the pass clear | UI | **~0** measured | — | none; only helps GPUs without L2 headroom | no-go (housekeeping) |
| 17 | **Move the preview downsample to the VP** | NV12 | **~0.6** (estimate) | 0.01 | a D3D11 VP path, a shared output texture, a fence; destination is D3D12 | **no-go** |
| 18 | **Smaller window** | UI | **−45 %** of the pass (1.06 → ~0.58 at 15/s) | 0.032/pass × redraws | everything gets smaller | needs a decision (the user's) |

The conditions behind the top moves, so they are not mistaken for tweaks:

- **M1** is legal only for layers whose coverage is provably opaque (alpha 1, a blend mode that is opaque
  at alpha 1, unrotated rectangle covering the canvas). `Normal` at opacity 1 qualifies; `Multiply`/
  `Darken` fade towards white and do **not**. The conservative whitelist is the same shape as `damage`'s.
- **M2** applies to the vertical/studio/projector/sheet paths; the siblings already share the
  `wgpu::Device`, and a shared texture must outlive both submits (the shared-ring hold machinery already
  does this for capture textures).
- **M3** is legal only for chains where the user accepts the order change; rank it below M1/M2 for exactly
  that reason.
- **UI move 4** is the only UI move that changes the order of magnitude; the Qt shell's `TextureItem`
  already approximates it inside one scene graph. It needs the same four states as `GPU-BUDGET.md` §1,
  measured *with the game* on the other box, because the case for it is scheduling footprint, which no
  single-box number can show.
- **`GPU-BUDGET.md` note:** none of M1–M4 adds a pass or a texture read per frame — M1 and M2 remove
  passes, M4 makes the same passes smaller, and M3 makes one pass 3–4× smaller **but changes pixels**, so
  it is the only one of the four that needs the SSIM/VMAF parity gate rather than a GPU-budget proof.

Two things that are *not* moves and should not be proposed again: baking the glass backdrop (measured to
cost more, #15) and lowering `desired_maximum_frame_latency` as a performance claim (it changes
scheduling, not execution, and needs the owner's judgement on judder, #9).

**Top three.** (1) the preview's own surface — the only UI move that changes the order of magnitude;
(2) the tooltip re-check bound — free, immediate, and it is what makes "interacting" 42/s instead of
~25/s; (3) the preview rate — the honest, user-visible knob that removes a third of the presents. All
three together would put the owner's window at roughly **0.4–0.5 ms/s of UI+present 3D work at idle**
(from ~1.5) and **~1.6–2.0 ms/s while interacting** (from ~4.2), with every remaining present one the
user asked for. On the compositor side, M1 and M2 are the only moves that remove passes rather than
shrink them.

---

## 9. The floor

> **The floor.** For a scene of **N layers and F filter groups** on one canvas, per frame:
>
> ```
> passes = 1 (composite) + F_dynamic (one per filtered layer that changes this frame)
>        + 1 (preview rescale, only if compose size ≠ dock size, uncounted)
>        + 2 (NV12 luma + chroma, only if something wants NV12)
> composes during a transition: 3 instead of 1, and filter passes ×2 for the two scenes
> ```
>
> **F counts filter groups after fusion, not filter steps:** up to 8 pointwise steps in one chain are
> still one pass (1, 3 and 6 steps all measured `filter passes 1.00`; 6 steps with fusion off measured
> 6.00). `F_dynamic` is 0 for a still filtered layer (prefix-baked), 0 for an offscreen one, 0 for
> identity chains. The composite itself grows with N: ≈0.012–0.015 ms/frame per extra full-canvas
> area-sampled layer (derived), on top of 0.007–0.020 for 2–3 draws. Each 1080p filter pass is
> 0.071 ms/frame as the frame's only filtered layer and 0.028 ms/frame for each further one.
>
> **The realistic gaming shape — 4 layers, one 1080p game layer with one fused chain, 720p preview dock —
> is 2 passes and ≈0.11 ms/frame of 3D (≈6.4 ms/s, 0.64 % of a 60 fps frame).** Its frame-loop CPU
> (`sources + compose`) is **2.8 ms/frame: ~25× the whole 3D budget. The 3D engine is not the app's
> floor; it is the cheapest thing in the frame.** The one shape that produces real work is many dynamic
> full-canvas filtered layers: six of them are 7 passes and ≈0.08 (composite, 7 draws) + ≈0.21 (six
> filter passes in one encoder) ≈ **0.3 ms/frame, ≈18 ms/s**.

### 9.1 The terms

| term | measured (ms/frame) |
|---|---:|
| one composite, 2–3 layers | 0.007–0.020 |
| one composite, 4 full-canvas draws (3 filtered layers) | 0.034–0.036 |
| one composite, 7 full-canvas draws | 0.078–0.084 |
| one extra full-canvas 1080p layer, area-sampled into the composite (derived) | ≈0.012–0.015 |
| one fused filter pass, as a frame's only filtered layer (includes that frame's fx submit) | 0.071 |
| one *extra* filter pass in the same frame (the cost of `G` growing by one) | 0.028 |
| one filter pass on the 320×180 row layer | 0.007 |
| two NV12 passes together | 0.0023 |

The floor does not move by re-arranging passes: it is dominated by the one pass that writes the layer at
source size. What *does* move it is not running that pass (`F_dynamic` → still/covered/identity) or
running it smaller (a shrunk source).

### 9.2 The UI's floor, kept separate and why

The UI lane's floor is a **different quantity** — ms/s of a different consumer at a different rate, not a
per-frame pass count — so it is stated here rather than folded into the block above. Its answer: the UI's
own contribution can fall from 1.06 ms/s to ~0.05–0.1 ms/s with the preview on its own surface; absent
that, the realistic floor is ~0.5 ms/s (15 preview presents/s) plus ~1 Hz of still-layout redraws. DWM's
composite floor is ~0.2–0.4 ms/s (preview-sized), and the present itself is 0 execute. Its today/floor
table is §7.1.

---

## 10. Disagreements, units traps and run-to-run movement — kept

### D1. The preview pass: 0.039–0.046 standalone vs 0.01–0.02 in-app

Three numbers exist for the same pass, and they are all kept:

| figure | source | what it is |
|---|---|---|
| **0.039–0.046 ms** | the **DXGI lane's standalone probe** (figure carried with this reconciliation; it is not in the fx/NV12/UI documents) | the pass timed in isolation, outside the app |
| **0.01–0.02 ms** | the **preview-cost lane**, its own timestamp pair inside the running compositor | **in-app** |
| **~0.01 ms** | the **NV12 lane's inventory** | an estimate, `~0.6 ms/s` |

**Which is in-app: the 0.01–0.02 ms figure.** That is the one to quote for the app's cost; the
0.039–0.046 standalone figure is the isolated-pass number and is retained as such, not averaged in. The
UI lane's own experience is relevant to why a standalone probe is the fragile one: on this driver a
timestamp written *inside* a pass landed at a pass boundary — four full-window layers timed the same as
one — so a single-pass standalone probe is exactly the measurement that failure mode would bite. Neither
figure is discarded; this section is the reconciliation.

The fx lane adds the accounting fact that makes the disagreement easy to misread: the preview rescale is
**not counted** in `compose passes`, so no compose row secretly includes it.

### D2. The filter pass: `0.01` (NV12 inventory) vs `0.071` / `0.028` (fx chain test)

The NV12 lane's per-pass table prices a filtered layer at `0.01 ms/frame`; the fx lane measures the chain
itself at `0.071 / 0.074` on the two fused runs, as a frame's only filtered layer including that frame's
fx submit, and `0.028` for each further pass in the same frame.

Both are kept. They are not the same quantity: the fx number comes from a dedicated timestamp test that
separates a fused chain from an unfused one and a first pass from a marginal one; the NV12 `0.01` is a
one-line inventory value for the pass class in its own scene (`encode-mixed`, 1080p), where the composite
itself reads `0.0122`. Use the fx figures for a filter-pass decision and the NV12 figure only as the
order of magnitude of a filtered layer in that row.

### D3. The different "compose" numbers — never compare them directly

- **`compose GPU` (fx)** = the composite only, 0.007–0.084 across its rows; excludes filter passes and
  the preview.
- **`main canvas` (NV12)** = one compose pass, 0.0122 (`encode-mixed`) / 0.0061 (`encode`).
- **`compose total` (NV12)** = the whole submission — passes, copies, read-back, encoder feed — 0.6183 /
  0.343–0.392.
- **`compose` in `gpu busy`** = the compositors' timed passes (`gpu[0]+gpu[1]`), which is a third
  aggregate again.

They differ by two orders of magnitude because they bracket different work. §10 of the NV12 lane's
original document called the `other 36.22` line the copies, presents and read-back submission; the segment
marks (§1.2) now name them.

### D4. Glass: `GPU-BUDGET.md` says U5 is allowed; the measurement says it regresses

U5 (bake the backdrop) is listed as allowed in `GPU-BUDGET.md` §2. The UI bench measures a full-window
textured quad at **+0.025 ms/pass** against ~0 for the four constant-colour meshes, i.e. +0.38 ms/s at 15
redraws/s and +1.05 at 42. Both statements are in the record; the **measurement is the binding one** for
this GPU (the budget note predates it), and the move is a no-go in §8.

### D5. Run-to-run movement is part of the evidence, not noise to hide

§1.4 keeps the fx first-clean-batch values beside the final ones (−77 % on one row), and the discarded
contended batch is archived. The UI lane notes its bench ran on an unboosted card (2640 of 3120 MHz; add
~18 % for a boosted one) and that its tessellation mean is useless under load, so it quotes the min of 60.
The NV12 lane discarded contended runs and uses its `4k` row for counters only. A number quoted from this
document is only comparable within its own lane and run.

---

## 11. What is still unmeasured

1. **Per-engine A/B on a quiet GPU** (NV12): `encode` (in-process encoder only, `nv12 passes 0.00`) vs
   `encode-mixed` (`nv12 passes 2.00`) with `GPU Engine(*)\Utilization Percentage` split by engine, same
   scene, alternating order. Expect 3D flat within noise and VideoProcessing flat; the numbers that
   would move are Copy and the read-back path.
2. **4K→4K NV12** (NV12): no row produces a 4K canvas with a 4K NV12-taking output; §6.3's 4× is a
   derivation. A row needs a 4K `VideoSettings.output_width/height` and a hardware encoder destination.
3. **VP-vs-shader parity** (NV12): the four tests in `nv12/ANALYSIS.md` §4. Not needed for the no-go, but
   it is the gate if anyone moves the *encoder's* conversion the other way.
4. **The occlusion cull** (fx M1): no "fully covered" bench row exists. The pass saving is measured; the
   cull is not.
5. **The shared filtered texture** (fx M2): code path, not measured. Needs a multi-canvas bench.
6. **The 4K filter pass** (fx M3): ≈0.11 ms/pass at 4K is a derivation from the 0.028 ms 1080p marginal
   cost, not a run.
7. **The app's `ui` per pass with the real UI** (UI): `FERROUS_PERF_LOG=1`, 60 s idle with a live preview,
   read `ui N ms/s ÷ redraws/s`. The 0.0707 ms is that number from the 2026-12-09 session; the bench
   brackets it at 0.028–0.055 ms for a lighter stand-in.
8. **The pass's vertex and index count** (UI): one number in the existing perf line. The stand-in's
   11 306 verts is a guess at the real shell's mix; without it every geometry saving is an estimate.
9. **DWM** (UI): `\GPU Engine(*)\Utilization Percentage` filtered to `dwm.exe`, app visible at 15/s vs
   minimised, 60 s each. The only way to replace §7.6's 0.03 ms proxy.
10. **The tooltip A/B** (UI): hold the pointer over one button, log `UI redraws:`; expect ~60/s before,
    ≤20/s after, no visual difference in when the tooltip opens.
11. **The preview pass's true in-app cost** (D1): one instrument, same scene, standalone vs in-app, to
    close the 0.039–0.046 vs 0.01–0.02 gap.
12. **The `compose GPU` column under GPU occupancy** (fx): the gate covers pacing and fallback, not a
    neighbouring lane's GPU work inflating the compositor's timestamps. The pass counts are stable; the
    ms column needs a quiet card.

---

## 12. Sources, reproduction, and what each branch carries

### 12.1 Sources

- **fx:** `crates/ferrous-render/src/gpu.rs` (`GpuCompositor`, `layer_draws`, `prefix_plan`, the composite
  shader's area taps, `compose_transition`), `gpufx.rs` (fusion, `MAX_FUSED`), `filters.rs`
  (`is_identity`, `plan`, `groups`), `crates/ferrous-engine/src/lib.rs` (`compose_vertical`),
  `crates/ferrous-engine/examples/render_bench.rs`, `tools/bench-fx3d.ps1`, `docs/wip/fx3d/`,
  `docs/wip/fx3d-contended-1/`.
- **NV12:** `gpu.rs` (`Nv12Pass`, `texture_for_nv12`, `PreviewPass`, the plane copies and read-back,
  `plan`-adjacent setters), `engine/src/lib.rs` (`plan_nv12` / `plan_nv12_served`, the per-frame consumer
  choice, the perf line), `ferrous-nvenc/src/fabric.rs` (BGRA slots, VP colour spaces, the blit, the NV12
  ring, claim/fence policy), `ferrous-output` (`convert.rs`, `push_frame`, colour declaration),
  `docs/archive/wip/nv12/ANALYSIS.md`, `AUDIT-ENCODE-OUTPUT.md` §E10, `L10-DESIGN.md`, `GPU-BUDGET.md` §2.
- **UI:** `HUNT-PRESENT.md` §§0, 3–4, 8, `app/src/theme.rs:962-1015`, `app/src/mod.rs:1594`,
  `vendor/egui/src/.../tooltip.rs:416-430`, eframe/egui-wgpu 0.37 (`wgpu_integration.rs:822`, `:901`;
  `winit.rs:566-578`, `:594-601`, `:684-748`, `:756-764`, `:786-793`), `tools/ui3d-bench`,
  `GPU-BUDGET.md` §§1, 5, 6, `POLISH-LEDGER.md` §1.
- **This merge:** `crates/ferrous-engine/src/lib.rs` (`gpu_busy_line`), `crates/ferrous-render/src/gpu.rs`
  (`SEG_TS_INDEX`, `SEGMENTS`), for the perf-line names only.

### 12.2 Reproduction

```powershell
# fx: one row, then the whole 16-row matrix (retries a row whose GPU state is not clean)
cargo build -p ferrous-engine --example render_bench
$env:FERROUS_BENCH_FILTER_LAYERS=6; $env:FERROUS_BENCH_PREVIEW_WIDTH=1920
.\target\debug\examples\render_bench.exe 5 gpu filters --warmup 4 --json out.json
pwsh -File tools/bench-fx3d.ps1
# the per-pass GPU time of a 1080p chain, fused vs not
cargo test -p ferrous-render --lib -- --ignored --nocapture filter_chain_gpu_time

# NV12: the encode-mixed row and the encode control (both need FERROUS_PERF_LOG=1, FERROUS_GPU_STATS=1)
.\target\debug\examples\render_bench.exe 10 gpu encode-mixed --warmup 3
.\target\debug\examples\render_bench.exe 10 gpu encode --warmup 3

# UI: the cost model (headless; no window, no surface, no app launch)
cd tools\ui3d-bench; cargo run --release
```

A fx row is quotable only with `sd < 1.5 ms`, `gpu resets 0`, `cpu fallback false`. An NV12 run is
quotable only if `frame interval`, `lagged` and `missed` are clean. The UI harness prints adapter,
backdrop mesh build time, then per size and case: ms/pass, vertices, indices, upload KiB, CPU ms/frame.
Its shape mix is a stand-in (top bar, left rail, program dock with a preview quad, an 8-strip mixer with
12-segment meters, a 12-cell status bar, ~60 text runs); its purpose is the cost per pass/per
megapixel/per draw, not the shell's exact frame.

### 12.3 What each branch carries besides its copy of this file

| lane | what is on the branch | status |
|---|---|---|
| fx | `render_bench` knobs (`FERROUS_BENCH_FILTER_CHAIN`, `_LAYERS`, `_IDENTITY`, `_OFFSCREEN`, `_UNDER`, `FERROUS_BENCH_PREVIEW_WIDTH`, `FERROUS_BENCH_TRANSITION_HOLD`; `filtered_chain_n`; `gpuResets`/`gpuCpuFallback` in the row line and JSON), `tools/bench-fx3d.ps1`, the run logs under `docs/wip/fx3d/` | instrumentation; no engine behaviour |
| NV12 | documentation only; the two temporary instruments (timestamps on `Nv12Pass::encode`; `{:.4}` in the per-pass line) were applied for the numbers and **reverted** | docs only |
| UI | documentation only; `tools/ui3d-bench` is a detached crate and is not part of the workspace | docs + a detached harness |

The NV12 instruments, if anyone needs to re-take those numbers: (1) `Nv12Pass::encode` takes
`ts: Option<(&QuerySet, u32)>` and sets `timestamp_writes` on each of its two render passes, exactly as
`texture_for_nv12` already does, with the record site passing `(query_set, yuv_timed_now)` when both
passes fit in `YUV_TIMED` (4); (2) the per-pass line prints `{:.4}` instead of `{:.2}` so 0.0023 ms is not
rounded to `0.00`. With (1) alone the pass prints as `0.00 ms` (an upper bound of 0.005).
