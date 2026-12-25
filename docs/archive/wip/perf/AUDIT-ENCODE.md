# AUDIT — encode / render / preview pipeline (read-only)

**Status:** audit only. Nothing measured yet, nothing changed. Ordered candidate list for the next
engineer, not a plan of record.
**Date:** 2026-12-07. **Tree:** `ui/modern-shell`. **Method:** code reading + the existing measured
results in `docs/archive/PLAN-STUDIO-RENDER.md`, `docs/GPU-BUDGET.md` §5, `docs/archive/REBUILD-PROGRESS.md` line 119.
**Rules followed:** no build, no `ferrous_qt` run, no `cargo`, no edits outside this file.
`crates/ferrous-link` was not read (another agent owns it).

`§A` is the program/encode path; `§B` is the preview / vertical / studio path (the extension).
`§C` is the list of things that must **not** be "optimised". `§D` is the measurement sequence.

GPU-BUDGET classes used below: **no-increase** (removes GPU work), **needs-proof** (may move work;
allowed only if every engine and VRAM stay flat or fall), **rejected** (must not be implemented as
written).

---

## 0. Status reconciliation — what is actually done, and where the brief is stale

Read before proposing anything; four items the brief still marks open are landed (P1-1, P1-2, P1-4
and P1-7's GPU mix).

| Item | Brief says | Code says | Evidence |
|---|---|---|---|
| P1-1 fused NV12 scale | `[ ]` open | **Done.** The pass has a source/dest uniform, four filters, and the engine asks for the output size | `gpu.rs:6639-6807` (`Nv12Filter`, `Nv12Params`, `kernel_rgb`), `gpu.rs:6970-6995` (two passes), `engine/lib.rs:4545-4587` (`plan_nv12` → `set_nv12_size`/`set_nv12_filter`); tests `nv12_bicubic_matches_a_reference_conversion` `gpu.rs:7388`, `nv12_default_output_is_unchanged_by_the_scale_uniforms` `gpu.rs:7366` |
| P1-2 repeat without copy | `[ ]` open | **Done.** `repeat` re-encodes the already-registered slot; no `CopyResource`, no `VideoProcessorBlt` | `ferrous-nvenc/src/encoder.rs:1067-1085`, `:365-378` (`begin` goes through the ring, which scans) |
| P1-3 filter fusion | `[x]` | **Done** (as logged) | `gpufx.rs`, `gpu.rs:7977` byte-identical test |
| P1-4 timestamp gating | `[ ]` open | **Done.** One atomic load per frame; the compositor records nothing while off | `engine/lib.rs:4263-4270`, `gpu.rs:3546-3600`, `:6280` |
| P1-7 GPU transitions | "deferred, classified rejected" | **The GPU mix landed.** `compose_transition` = 2 scratch composes + 1 mix pass, no read-back of either scene; the CPU blend is now a per-frame fallback only | `gpu.rs:2375-2507` (`TransitionPass`), `:5765-5832`, `engine/lib.rs:4911`, `:4973-5126`; tests `gpu_transition_fade_matches_the_cpu_blend` `gpu.rs:7129`, `a_cut_never_makes_the_mix_pipeline` `:7169` |
| P1-5 GPU nested scenes | deferred | deferred (unchanged) | `GPU-BUDGET.md:107` |
| P1-6 studio at preview size | open | **Open and de-prioritised by measurement** — see §B3 | `PLAN-STUDIO-RENDER.md:101-124` |
| P1-6 gate vertical | open | **Done for the ring path** (`v_ring_only`), not for the CPU-preview path | `engine/lib.rs:5264-5272`; measured `REBUILD-PROGRESS.md:119` (1.51 → 0.76 ms/frame) |
| P1-8 Lanczos LUT | open | **Open** (confirmed below, and worse than the brief says) | `gpu.rs:426, 449, 479`, `:465-475`, `:486-494` |
| P3-4 NV12 MRT | open | **Open, and the shape as written does not work** — see §A5 | `gpu.rs:6978-6995` |
| P3-5 pipeline prime | open | **Open** (still records twice on prime) | `gpu.rs:4437-4443` |

Also stale: `PERFORMANCE-AUDIT.md:77-82` ("studio composes and reads back both canvases every frame",
"vertical preview is drawn/published even when `pcfg.vertical` is false") describes a tree from before
the ring set; the vertical publish is now gated (`engine/lib.rs:5259-5272`) and studio's second compose
goes to its own ring (`:5577`). `PERFORMANCE-AUDIT.md:86-88` ("vertical FFmpeg outputs that take GPU
NV12 never receive a picture") is also not reachable as written: `v_bgra` is `!encoded`, so an FFmpeg
vertical output always gets BGRA. The real remaining vertical cost is §A2.

---

## §A. Program / encode path — ranked candidates

### A1. Studio mode still forces the program BGRA read-back and kills the program's pipelined read-back, although the studio pane is now served by its own ring

**Metric moved:** read-backs/frame (1.00 → 0.00 of the program picture), CPU% on the render thread
(a synchronous map + 8.3 MB memcpy per frame at 1080p), frame latency (one in-flight frame restored),
work mean.

**Evidence.**
- `engine/lib.rs:4475-4481`: `program_pipelined = pipelined_readback && transition.is_none() &&
  shared.studio_scene.lock().is_none() && …` — studio on ⇒ the program compose is synchronous
  (`compose_into`, `gpu.rs:4369`, which calls `discard_pending` + `collect` = `wait_slot`,
  `gpu.rs:6180`).
- `engine/lib.rs:4592-4598`: `let program_bgra = … || shared.studio_scene.lock().is_some();` ⇒ the
  program picture is read back as full BGRA every frame while studio mode is on.
- `PLAN-STUDIO-RENDER.md:35` states it plainly: *"The program's U11 penalties (studio forces BGRA +
  no pipelining) — **unchanged**: removing them is a separate work package … Studio on therefore
  still costs the old read-back plus the new preview compose."*
- Why it existed: the pre-ring studio preview was a second `compose_nested` on the **same**
  compositor (`engine/lib.rs:5588-5602`), which had to drain the program's pending frame and needed
  CPU pixels. With `compose_to_target` (`gpu.rs:5718-5749`) the studio scene is drawn into its own
  ring slot in its own submit, and the doc's own counter table (`PLAN-STUDIO-RENDER.md:89`) proves no
  read-back/copy/NV12/damage counter moves.
- Why BGRA is no longer needed for the *program*: the Qt pane takes the ring, the egui pane takes the
  GPU preview texture or `take_preview()` (`engine/lib.rs:4944`, `5506-5534`), and the only CPU
  consumers of the program picture are FFmpeg-process outputs and the virtual camera, both of which
  are already in `program_bgra` through `outputs_bgra` / `vcam_bgra` (`:4562-4574`).

**Size.** 1920×1080×4 = **8.29 MB per frame** read back, mapped and copied on the render thread;
at 60 fps that is **497 MB/s** of DMA + a ~0.5–1.5 ms memcpy + a GPU wait each frame. At 4K
(3840×2160×4 = 33.2 MB) it is **1.99 GB/s** and the wait dominates. Restoring pipelining removes a
per-frame GPU wait (`gpu_wait` in `perf`) and one full-frame copy into the read-back slot.

**Class:** **no-increase** (removes a read-back, a copy and a stall; adds no pass). It is the same
shape as P1-1's win, which was accepted.

**Change shape (for the implementer):** make both conditions depend on the path that actually serves
the pane — `studio_on && !studio_ring_live` — using `preview_ring_ready`/`applied_shared[Preview]`
(already computed at `engine/lib.rs:5553-5559`). Keep the penalties for the CPU fallback.

**Measurement.**
```powershell
$env:FERROUS_PERF_LOG = "1"; $env:FERROUS_GPU_STATS = "1"
cargo run --release -p ferrous-engine --example render_bench -- 10 gpu studio
```
Record from the `pipe/frame` line (`gpu.rs:319-374`): `compose passes` (must stay **1.50**),
`readbacks` (2.00 → must fall to **1.00**), `bgra readbacks` (1.00 → **0.00**), `canvas copies`,
`work avg/p95`, `gpu wait avg`, `main canvas rendered`. Then `pwsh -File tools/gpu-probe.ps1 -Launch`
for 3D/VideoProcessing/VRAM in the same four states.
**Accept:** readbacks 1.00, bgra 0.00, compose passes unchanged at 1.50, work mean not worse, 3D not
higher, program picture bit-identical (`a_preview_compose_leaves_the_program_picture_and_counters_alone`,
`gpu.rs:10817`, plus a pixel compare of the studio pane's ring against the pre-change build).
**Falsifier:** the studio pane shows the program instead of the staging scene, or a stale picture for
one frame after the pane appears; the program's recorded pixels change; 3D rises (the synchronous
copy was somehow hiding a stall).

**Throughput, not polish** — but it is also the largest single latency win on the studio path.

---

### A2. Vertical FFmpeg outputs pay a full BGRA read-back: P1-1's fused NV12 pass was never wired to the vertical renderer

**Metric moved:** read-backs/frame, bytes over the FFmpeg pipe, CPU% (in the engine *and* in FFmpeg's
`sws_scale`), work mean.

**Evidence.**
- `engine/lib.rs:5218-5236`: `v_bgra` is derived only from `needs_bgra_from_cpu()` (= `!encoded`,
  `ferrous-output/src/lib.rs`, so **true** for every FFmpeg output).
- The vertical renderer never receives `set_nv12`/`set_nv12_size`/`set_nv12_filter`: the only calls are
  `engine/lib.rs:4578-4587` and `:4941` (program) and `:5960` (the program compositor's probe). The
  vertical block (`:5283-5307`) sets `bgra`, `preview_width` and `encode_pts` only.
- `plan_nv12` is fed by `program_outputs(&o)` (`:4537-4553`), and `program_outputs` explicitly drops
  vertical outputs (`:1349-1361`, `.filter(|e| !e.vertical)`).
- The output sink already knows how: `Output::takes_nv12` / `needs_bgra_at` are size-aware
  (`ferrous-output/src/lib.rs`), so a vertical output at `1080×1920` served by an NV12 pass at exactly
  that size would take it with no change to the sink.

**Size.** Vertical canvas 1080×1920: BGRA read-back = **8.29 MB/frame** (30 fps ⇒ **249 MB/s**);
NV12 = 3.11 MB (1.5 bytes/px) ⇒ **−62 %** pipe bytes, and FFmpeg's BGRA→YUV conversion disappears
(the same win P1-1 measured on the program path). With the default bilinear filter the extra GPU cost
is one R8 + one Rg8 pass at the output size instead of the read-back; with Lanczos selected it is
36 taps/pixel — see A3/A5 before enabling a non-bilinear output filter.

**Class:** **no-increase** (one conversion pass replaces a larger read-back + upload; it is P1-1's
change applied to the second renderer). If the vertical output is served by *both* the ring and an
output, the pass is still one per fed frame.

**Measurement.** The encode harness already exists and is row-validated:
```powershell
pwsh -File tools/gpu-encode-budget.ps1 -Rows nvenc,x264 -Seconds 40     # program reference rows
```
Mirror the `nvenc` row with the Vertical record destination set at 1080×1920 (or add a `vertical` row
to the tool); it drives `tools/soak-av.ps1` and reads 3D/VideoEncode from the app pid's single engine
instance, and marks an NVENC row INVALID if `VideoEncode == 0` or no session is live — which is what
makes the reading trustworthy. Record from the engine (`FERROUS_PERF_LOG=1`): `readbacks`,
`bgra readbacks`, `nv12 passes`, `work avg/p95`; plus the output file's bitrate and SSIM
(`docs/BENCHMARKS.md`) and A/V drift after a 30-minute record.
**Accept:** `bgra readbacks` falls by the vertical frames, `nv12 passes` rises by exactly the vertical
fed frames, engine CPU % falls, SSIM ≥ the BGRA path at the same bitrate, no A/V drift, no frames
dropped.
**Falsifier:** read-backs do not fall; SSIM drops; the vertical file's first frame is black or the
output stalls (that would mean the vertical `collect` returned an empty frame — the exact failure mode
`PERFORMANCE-AUDIT.md:86-88` warned about).

**Throughput.**

---

### A3. P1-8 Lanczos: the horizontal weight is evaluated per (row, column) pair — 36 kernel evaluations with 72 `sin()` instead of 6 with 12 — and `textureDimensions()` is re-evaluated per tap

**Metric moved:** ALU/fill on any layer (or output) using Bicubic/Lanczos — i.e. GPU time and the
`GPU per pass` timestamp; nothing else.

**Evidence.**
- `gpu.rs:486-494`:
  ```
  for (var j = -r; j <= r + 1; j++) {         // 6 rows
      let wy = select(cubic_w(...), lanczos_w(...), lanczos);
      for (var k = -r; k <= r + 1; k++) {     // 6 columns
          let w = wy * select(cubic_w(f32(k) - f.x), lanczos_w(...), lanczos);
  ```
  the **x** weight depends only on `k` but is recomputed for every `j` ⇒ `6 × 6 = 36` evaluations
  instead of 6. `lanczos_w` (`gpu.rs:465-475`) calls `sin` twice, so a Lanczos layer costs **72
  `sin()` per fragment** instead of 12.
- `texel()` (`gpu.rs:448-451`) calls `vec2<i32>(textureDimensions(tex))` for **every** tap (36 per
  fragment), and `kernel_sample` calls it again (`:479`) and `shrink_sample` (`:426`), i.e.
  `textureDimensions` is not hoisted to a uniform although the pass already has `p.canvas` and the
  layer's source size is known at bind time.
- `PERFORMANCE-AUDIT.md:93` and the brief's P1-8 named this; `GPU-BUDGET.md:78` classifies the LUT
  version as allowed and the separable version as needs-proof.

**Size.** For a full-canvas 1080p Lanczos layer: 2.07 Mpx × 36 taps = **74.6 M texture loads** and
**149 M `sin()`** per frame. Hoisting the x weights into 6 registers removes 30/36 of the weight
maths and 60/72 of the `sin()` (a ~83 % cut of the kernel ALU) with **zero** change to the pass
count, the taps' addresses or the rounding order (the same weights, multiplied in the same order —
`w = wy * wx`, so the result is bit-identical). Passing `textureDimensions` in the uniform removes the
remaining per-tap resource query (36/fragment). A 1-D LUT (P1-8's recommendation) is a further
reduction but needs a texture and a bind-group slot; the hoist needs neither.

**Class:** **no-increase** (fewer ALU ops, same passes, same fill). The separable variant is
**needs-proof** (adds a pass) — do the hoist and the uniform first.

**Measurement.**
```powershell
$env:FERROUS_GPU_STATS = "1"
cargo run --release -p ferrous-engine --example render_bench -- 10 gpu filters
```
with the benchmark's `filters` scene changed (a separate run, `filters_lanczos` is worth adding) to
select `ScaleFilter::Lanczos` on one full-canvas layer. Record `GPU per pass: compose … ms`, work
mean, and the existing per-pixel tests:
`cargo test -p ferrous-render --release bicubic_and_lanczos_are_sharper_than_bilinear nv12_bicubic_matches_a_reference_conversion`.
**Accept:** identical output (the existing per-pixel diff tests pass with 0 differ, as P1-3's fusion
did), compose GPU time down, compose passes unchanged at 1.00.
**Falsifier:** any per-pixel difference; GPU time flat (then the kernel is not the bottleneck at that
fill — stop).

**Throughput**, but opt-in only: `Nv12Filter::of` (`gpu.rs:6660-6669`) maps `Auto`/`Bilinear`/`Area` to
a single bilinear tap, so the default path is unaffected and the win only matters for users who pick
Lanczos.

---

### A4. Auxiliary compositions still drain the program pipeline: every multiview / source-view / Link-scene tick costs the program one extra full compose

**Metric moved:** work mean, compose passes/frame, read-backs (the auxiliary compose's own BGRA
read-back), frame latency.

**Evidence.**
- `engine/lib.rs:4945` sets `compositor.set_pipelined(false)` after the program compose, and it is
  only re-enabled per frame at `:4600`. Every later compose in the same frame therefore goes through
  `compose_into` → `discard_pending()` (`gpu.rs:4447-4452`) + `collect` (`wait_slot`).
- `compose_pipelined` still records the layer set **twice** when it primes
  (`gpu.rs:4437-4443`), so the next program frame after an auxiliary compose pays **+1 full
  compose**. Brief P3-5 is open.
- Multiview: one `compose_nested` at canvas size every 100 ms (`engine/lib.rs:5612-5626`) plus
  `ferrous_render::preview_rgba(&f, 360)` (`:5626`, implementation `ferrous-render/src/lib.rs:1335`: a
  rayon box-downscale of a full BGRA frame, `taps²` samples per output pixel).
- Source view: one `compose_nested` at canvas size every 33 ms (`:5648-5688`) plus a per-pixel
  BGRA→RGBA copy loop on the render thread (`:5694-5700`).
- Both also set `force_base` (`:4714-4715`), so P0-6's smaller compose is disabled while either is on.
- `PERFORMANCE-AUDIT.md:70-74` and `:75-76` are still accurate.

**Size.** Multiview at 10 Hz: 10 auxiliary composes/s + up to 10 prime composes/s = **+0.17
compose/frame at 60 fps**, each a full 1920×1080 clear + up to N layer quads, plus 10 × 8.29 MB/s of
read-back and a 360-wide box filter of 10 × 2.07 Mpx. Source view at 30 Hz: 30 composes/s + up to 30
prime composes = **+0.5 compose/frame**, plus 30 × 8.29 MB/s. A thumb-sized side render
(`compose_to_target`-style, 360×202 = 72 kpx vs 2.07 Mpx) would cut the fill by **96 %** and the
read-back to zero — but it adds a *new* target ring and its fence protocol.

**Class:** **needs-proof** as a side-render target (it adds a small pass and a ring but removes a full
canvas compose + read-back per tick); **no-increase** for the two cheap parts — recording once on
prime (P3-5, `gpu.rs:4438-4439`) and not discarding the pending frame (the side path already exists:
`compose_side` never touches `pending`).

**Measurement.**
```powershell
$env:FERROUS_PERF_LOG = "1"
cargo run --release -p ferrous-engine --example render_bench -- 10 gpu multiview
pwsh -File tools/pipeline-budget.ps1 -Scenes light,heavy
```
Record `compose passes/frame`, `layer draws`, `readbacks`, `work avg/p95`, `lagged`, 3D %.
**Accept:** with multiview open, `compose passes` ≤ 1.00 (program) + 10/60 (thumbs), program
`lagged` 0, work mean ≤ light + the thumb cost; P3-5 alone must show `compose passes` unchanged on
`light` and no counter move (it only removes the post-drain double record).
**Falsifier:** 3D rises, or the multiview thumb lags a scene behind (the round-robin order is
observable in the row).

**Throughput** (P3-5) + **polish** (the 33 ms source-view copy loop).

---

### A5. P3-4 "NV12 in one pass (MRT)" cannot be done as written; the real saving is to sample once per *output pixel*, and the Y/UV split already gives that

**Metric:** would be `nv12 passes` 2.00 → 1.00.

**Evidence.** `gpu.rs:6978-6995` runs `fs_y` into `R8Unorm` at `dst` and `fs_uv` into `Rg8Unorm` at
`dst/2`; both call `sample_rgb(v.uv)` (`:6782-6793`). One render pass cannot write an attachment at
half the target's size: D3D12 applies one viewport/scissor set to every RTV, so a half-res UV
attachment would need the UV write to be a different pixel per fragment. Two attachments at full res
would write 4× the chroma texels and change the readback layout (`Nv12Pass::y_row`/`uv_row`,
`:6955-6956`).

**What is already true:** the UV pass runs at a quarter of the fragment count, so the duplicated
`sample_rgb` costs 1 + 1/4 = **1.25 kernel evaluations per canvas pixel**, not 2. With the default
bilinear filter that is 1.25 texture samples; with Lanczos it is 1.25 × 36 = **45 texel loads per
canvas pixel** — which is why the fused pass should keep a bilinear filter unless A3's hoist lands
first.

**Class:** **rejected as written** (P3-4). Do not spend time on MRT; fix A3 instead.

---

### A6. Small allocations on the read-back path (P3-6/P3-7 remainder)

**Metric:** allocator traffic / CPU% only; no GPU change.

- `gpu.rs:6227`: the preview RGBA buffer is a fresh `Vec::with_capacity` per preview frame (1280 px
  wide ⇒ 1280×720×4 = 3.7 MB at 30 fps). `take_preview` hands it out, so a pool needs a
  return-to-pool path (`PreviewFrame` is `Arc`'d in `engine/lib.rs:5533`).
- `ferrous-output/src/convert.rs:224`: `for_each_init` scratch per rayon worker per frame (P3-7).

**Class:** **no-increase** (CPU only). **Polish**; only worth it if an allocator trace shows it.
**Falsifier:** no measurable CPU change in `work avg`.

---

## §B. Preview / vertical / studio path — ranked candidates

Mechanism, first, because every candidate below depends on it:

- A ring slot **is** the compose target (`gpu.rs:5300-5328`, `shared_frame_targets` `:1153-1167`), so
  publishing costs **no copy** — unless B3 damage tiles are active, in which case the persistent canvas
  is blitted into the slot by a full-screen pass (`gpu.rs:5308-5311`, `5456-5468`).
- A live ring **bypasses the memo** (`ferrous-render/src/lib.rs:595-616`), deliberately: a memo hit
  would skip the submit the consumer waits for.
- Target rates are per target: program `max_fps = 0` (every rendered frame), studio preview 30,
  vertical 30 (`SharedPreviewConfig`, `engine/lib.rs:204-215`; shell side
  `ui-qt/enginebridge.cpp:5122-5136` and `:5284-5296`).
- Which targets compose, and when:
  - program: `shared_on = program_ring_due && ring exists && supported` — **no held gate**
    (`engine/lib.rs:4896-4900`), by design, with the measurement that killed the held gate in the
    comment at `:4654-4663` ("measured: 6 fps with the pane visible");
  - studio preview: `preview_target_due = ready && due && (held || never published)`
    (`engine/lib.rs:4028-4030`, used at `:5559-5564`);
  - vertical: `v_ring_due = ring_ready && due`, and if the ring is the **only** consumer and it is not
    due, the last picture is reused and nothing is composed (`engine/lib.rs:5264-5272`).

**Does anything compose with no consumer drawing?**

| State | Program | Studio pane | Vertical |
|---|---|---|---|
| dock closed / tab not current | **no** — the shell withdraws the request (`ui-qt/Main.qml:571-585`, `sharedpreviewcontroller.cpp:147-192`) | no (withdrawn, and the held gate is a second guard) | **no** — withdrawn (`ui-qt/Main.qml:587-597`, `verticalpreviewcontroller.cpp:153-176`) |
| app minimised | **no** — the binding includes `root.visible && root.visibility !== Window.Minimized` | no | no |
| window hidden / `layoutReady` false | no (`when: root.layoutReady`) | no | no |
| **window occluded by another window** (not minimised, still `visible`) | **yes, every frame** | **yes** (it keeps its lease: `is_held()` is lease-count > 0, `shared.rs:641-643`) | **yes, 30 fps** |
| **consumer hung, holding a lease** | ring keeps composing; `prepare` stages a GPU wait on the held slot (`shared.rs:655-695`) | same | same |

So the demand signal is right for hidden/minimised/closed, and wrong for *occluded* and *stalled* —
those are B2 and B5.

---

### B1. The program ring publishes every frame into a pane that paints at ~30 Hz; with a static scene that is 60 composes/s for 30 pictures (and the memo cannot help while the ring is live)

**Metric moved:** compose passes/frame, work mean, 3D %, and the pane's own acquire rate.

**Evidence.**
- `ui-qt/enginebridge.cpp:5122-5136`: the program ring's `max_fps` is **0** unless
  `FERROUS_PREVIEW_RING_FPS` is set, with the note *"A 30 fps preview ring is a known lever for the
  single-PC case, but its measured saving could not be separated from window occlusion on the test
  machine, and it changes preview smoothness — so it stays opt-in"*.
- `ferrous-render/src/lib.rs:595-597`: `shared_live` disables the memo, so a **static** scene pays a
  full compose (prefix blit + clear) per published frame instead of one.
- The consumer acquires per painted frame and releases; the ring has 3 slots
  (`shared.rs:270-272`), so a 30 Hz consumer leaves ≥1 slot always free.

**Size.** At 1280×720 the canvas clear + one full-canvas quad is 0.92 Mpx/frame; publishing at 60 Hz
is 55 Mpx/s and 3.7 MB written into a ring slot per frame (221 MB/s). Halving to 30 Hz halves both,
and for a static scene takes the compose from 60/s to 30/s (or to ~0 with the memo restored — see
B3/B4). Nothing is lost to the *picture* (the pane cannot show more than it paints), only to
smoothness for a 60 Hz-displayed preview.

**Class:** **needs-proof** — it removes GPU passes (allowed in principle) but it changes what the
consumer sees, and the previous attempt could not be attributed. `GPU-BUDGET.md` §5 also records that
the Qt window presents **twice per painted frame** (~62 painted / ~125-130 swaps), which is a
confound in every preview measurement to date.

**Measurement (this is the measurement the shell comment says is missing).**
```powershell
# A: default (0 = every frame).  B: paced.
$env:FERROUS_PREVIEW_RING_FPS = ""            # A
$env:FERROUS_PREVIEW_RING_FPS = "30"          # B
ui-qt\build\ferrous_qt.exe
```
Keep the window **fully unoccluded and focused** (the confound), preview dock visible, a *moving*
scene (so the memo cannot mask the difference), and read:
- engine: `[shared-preview-stats] … fps=` (producer), `pipe/frame` compose passes, work mean,
  `gpu wait avg`;
- shell: `QQuickWindow::frameSwapped` count (the double-present artefact means **do not** use the
  app's fps readout as the painted-frame count — `GPU-BUDGET.md:161-190`), and the number of
  `tryAcquire` calls that returned a new serial;
- Windows: `pwsh -File tools/gpu-probe.ps1 -Launch` 3D %.
**Accept:** producer fps 30 ±1, acquired-picture rate ≥ 28/s, 3D falls by ≥ the modelled
50 % × (pane's share of 3D), work mean falls; **no** visible stutter (the acceptance is owner-visible,
so record the painted-frame cadence).
**Falsifier:** the pane's picture rate falls below the underlying display's refresh of the *pane*
(e.g. 30 → 29 but the pane is 60 Hz and the user notices), or 3D does not move (then the publish is
free and B1 is dead — publish the null result).

**Polish/decision**, not a pure throughput win: `GPU-BUDGET.md` §4 says a smoothness trade needs the
owner.

---

### B2. An *occluded* window keeps the program and vertical rings requested: the engine composes a full program picture and a full vertical picture into slots nobody reads

**Metric moved:** compose passes/frame, 3D %, work mean — the same rows B1 moves, for the "nobody is
looking" state that today is only handled for hidden/minimised.

**Evidence.**
- `ui-qt/Main.qml:571-585`: `value: previewPanel.visible && … && root.visible &&
  root.visibility !== Window.Minimized`. `visible`/`visibility` do **not** change when another window
  covers ours, and Qt does not stop rendering the scene graph on occlusion by default.
- Engine side: the program target has no held gate (`engine/lib.rs:4896-4900`) and
  `shared_target_held` (`gpu.rs:1105-1117`) is only consulted for the studio target.
- The comment at `engine/lib.rs:4654-4663` is explicit that a held-sampled write gate was tried and
  removed because leases are per painted frame (measured 6 fps). That is why this must be gated on
  **time since the last paint**, not on `held`.
- `GPU-BUDGET.md:100` already records the vertical consequence: a *requested* ring also forces
  `force_base` (`engine/lib.rs:4709`), so P0-6's smaller compose is lost while it is on.

**Size.** The whole program compose (up to N full-canvas quads + prefix blit at 0.92 Mpx @720p /
2.07 Mpx @1080p) plus the vertical compose (2.07 Mpx at 1080×1920) per frame, for zero pictures
delivered. At 60 Hz that is the `light` row's entire cost (work mean 2.47-2.56 ms/frame,
`PLAN-STUDIO-RENDER.md:67`) burnt while the window is behind another.

**Class:** **no-increase** (removes work; no new pass). It is a *shell* change plus, at most, an
engine helper.

**Change shape:** in `SharedPreviewController`/`VerticalPreviewController`, withdraw after e.g.
500 ms with no `QQuickWindow::frameSwapped` (the same signal `EnginePreviewSource` already uses to
report frames), not on `held`. Do not touch the engine gate — it is correct and its failure mode is
documented.

**Measurement.**
```powershell
# 1: pane visible and painting. 2: an opaque maximised window in front of the Qt window.
pwsh -File tools/gpu-probe.ps1 -Launch      # note 3D % for each state after a 10 s settle
$env:FERROUS_PERF_LOG = "1"                 # main canvas rendered %, compose passes, work mean
```
**Accept:** 3D and work mean in state 2 fall to ≤ the "dock closed" numbers
(`REBUILD-PROGRESS.md:119`: dock hidden 0.0 %), and state 1 is unchanged. The pane must recover
without a restart when it is brought to front (falsifier: it latches off, the 6 fps failure again).

**Polish** (with a real throughput payload on the single-PC case).

---

### B3. Studio at pane size — measured, then rejected; what it would actually buy is VRAM, not time, and it breaks two things if done naively

**Metric it would move:** compose fill (GPU), VRAM of the preview ring.

**Evidence (measured, do not re-derive).** `PLAN-STUDIO-RENDER.md:80-105`:
- studio held at 30 fps: **1.50** compose passes/frame, preview pass **0.025-0.031 ms** of GPU time,
  but Windows 3D **+6.5 pp** and ≈**1.5 ms of engine-busy per compose**, i.e. *"the extra time is
  per-submit/driver work around a second render pass into an exported shared texture, not the 1080p
  fill"*.
- the ladder at `:118-124` says explicitly: *"Shape B (a preview-size renderer) would cut fill only,
  so it would **not** address the measured per-compose overhead; do not spend the 10-14 h on it before
  (1)"* — (1) being the preview-only memo (B4).

**What a pane-sized ring *would* save:** VRAM. The studio ring is allocated at the program canvas size
(`enable_shared_target_for` → `SharedCanvasRing::new(&self.device, (self.width, self.height), …)`,
`gpu.rs:964-999`; `vram_bytes` `shared.rs:601-606`): 3 × 1920×1080×4 = **24.9 MB** (23.7 MiB; the doc
measures +25.3 MB, `PLAN-STUDIO-RENDER.md:104`). At a 480×270 pane it would be 3 × 0.52 MB = **1.55 MB**
(−23.3 MB). Fill would fall from 2.07 Mpx to 0.13 Mpx per compose (−94 %), which the measurement above
says is worth ≤0.03 ms.

**What breaks / costs:**
1. `compose_side` has no transform scaling. The side path draws the layers it is handed
   (`gpu.rs:5718-5749`, `record_side` `:5882-5952`); the *caller* scales them
   (`compositor.scale_transform(transform)` at `engine/lib.rs:6749`, which scales from the renderer's
   **base** to its **current size** — the program's, not the side target's). A smaller side target
   would draw the scene at base coordinates: cropped, not scaled.
2. Resize churn. `reconfigure` bails while **any** ring is attached (`gpu.rs:3800-3802`), so a
   pane-sized ring must be a *distinct* allocation size per pane geometry; every dock resize would
   retire the generation and rebuild 3 textures + 3 (+N) fences (`gpu.rs:964-999`), and every holder
   re-opens by generation — the "generation rebuild storm" the brief worries about. The current
   canvas-sized ring is immune because a *pane* resize never changes the canvas.
3. The consumer scales regardless: the pane's `TextureItem` is `anchors.fill: parent`
   (`ui-qt/PreviewPanel.qml:591-615`), so a pane-sized texture would still be resampled by QML when the
   dock is not exactly that size — a quality change to be decided, not assumed.

**Class:** **rejected for now** on the time axis (measured), **needs-proof** on the VRAM axis (VRAM
must not rise; falling is fine). Sequencing: **B4 first**.

---

### B4. The studio preview has no memo: a static staging scene costs 30 composes/s (ladder step 1, unimplemented)

**Metric moved:** compose passes/frame (1.50 → 1.00 while the staging scene is still), work mean,
3D % on the studio path.

**Evidence.**
- `compose_side` (`gpu.rs:5718-5749`) always calls `prepare_side` + `record_side` + `publish`; there
  is no input-identity check. `Renderer::compose_to_target` documents it
  (`ferrous-render/src/lib.rs:522-535`: *"no read-back, no memo, no damage tiles…"*).
- The program path has the machinery to copy: `same_inputs` / `Memo::put_inputs`
  (`ferrous-render/src/lib.rs:110`, `:589-593`, `:646-655`), and `PLAN-STUDIO-RENDER.md:118-120`
  names it as the highest-value next step.
- Correctness constraint from the measured table (`:82`): *"studio on, nobody holds the preview
  target: compose passes 1.00"* — the memo must be **preview-local**, never touching the program's
  memo (`a_preview_compose_leaves_the_program_picture_and_counters_alone`, `gpu.rs:10817`).

**Size.** Removes up to 30 composes/s and 30 submits/s at 1080p (the measured +6.5 pp 3D and the
~1.5 ms/compose engine-busy, `PLAN-STUDIO-RENDER.md:101-103`), leaving 1.00 pass/frame. It does **not**
remove the ring's VRAM (24.9 MB stays until B3's deferred work).

**Class:** **no-increase** (strictly fewer passes and submits).

**Measurement.**
```powershell
$env:FERROUS_PERF_LOG = "1"
cargo run --release -p ferrous-engine --example render_bench -- 10 gpu studio   # held pane
```
plus the same scene with a still staging scene; record `compose passes` (must be 1.00 while still,
1.50 while animating), `layer draws`, `readbacks` (must not move), work mean, 3D % via
`tools/gpu-probe.ps1`.
**Accept:** still staging scene ⇒ 1.00 passes and 0 read-backs; animating ⇒ 1.50 as today; the
program's picture bit-identical; VRAM within 2 %.
**Falsifier:** the pane freezes when the staging scene animates slowly enough to change inputs
between two acquires (that would mean the memo keys on too coarse an identity), or the program's memo
is disturbed (the existing test fails).

**Throughput.**

---

### B5. A stalled consumer has no 500 ms eviction: one hung lease back-pressures the producer's GPU queue forever

**Metric moved:** frame drops / `gpu wait avg` / `lagged` (and, on the shell side, whether the app
recovers at all).

**Evidence.**
- `choose_slot` returns `wait: true` when every one of the 3 slots is still held (`shared.rs:234-247`).
- `prepare` then stages a **GPU wait** on that slot's fence (`shared.rs:655-695`), so the *next*
  submit blocks on the consumer's `free_value`. The render thread does not block — the GPU queue
  does, and every subsequent submit is behind it.
- `PLAN-STUDIO-RENDER.md:31`: *"No 500 ms eviction yet (a hung consumer still back-pressures via the
  staged wait, as at N=1)."* `DESIGN-STUDIO-MODE.md:332` lists the eviction rule as the guard for
  exactly this.
- `lease` accounting already has the timestamps needed (`SharedPreviewLifetime`,
  `shared.rs:86-154`; per-slot `acquired`/`fence`), but nothing ages them.

**Size.** Pathological rather than steady-state, which is why it ranks here: while it holds, the
producer stalls for as long as the consumer is stuck (a paused debugger, a hung projector window, a
Qt render thread that stopped before signalling free), and every output behind that queue drops
frames. There is no counter that says "a consumer is stuck" — only `gpu wait avg` and `lagged`
climbing.

**Class:** **no-increase** (removes a stall; adds no GPU work). The correctness risk is overwriting a
texture that a *live* consumer is still sampling, so the rule must be "no `free` signal for 500 ms",
not "no acquire".

**Measurement.** Reproduce with the ring test harness (`gpu.rs:10378`
`shared_preview_reuse_waits_for_the_consumer_free_value`) extended to *never* release, then:
`cargo test -p ferrous-render --release shared_preview` for the unit behaviour, and in the shell
suspend the Qt process for 2 s (`pssuspend`/debugger) with `FERROUS_PERF_LOG=1` on the engine; record
`gpu wait avg`, `missed`, `lagged`, and whether the engine resumes with a correct picture.
**Accept:** with a 500 ms eviction, the engine's frame cadence is unaffected by a suspended consumer
(≤ 1 frame of wait), the ring keeps publishing, and when the consumer resumes it re-acquires a *new*
slot (never the overwritten one). A live consumer that releases in < 500 ms must never be evicted
(counter + test).
**Falsifier:** visible tearing or a stale frame in a live pane; a generation rebuild when the rule
fires; a > 1 frame stall remains.

**Polish** (robustness), with a real "frame drops" metric.

---

### B6. The vertical ring is composed at 1080×1920 for a dock that draws it at a fraction of that — and a display-sized ring would move the TikTok guide boxes

**Metric it would move:** fill and ring VRAM (vertical path).

**Evidence.**
- The ring is allocated at the vertical compositor's canvas size (`gpu.rs:964-999`, called from
  `engine/lib.rs:4841-4845` at `size` = the vertical canvas from settings, `:4070-4076`).
- The dock draws it into `previewArea`, a 9:16 box inside the Preview dock
  (`ui-qt/PreviewPanel.qml:565-580`), typically a few hundred pixels tall; `VerticalTextureItem` fills
  that box (`:626-634`).
- The vertical canvas has **no** output-side consumer of the *ring*: a vertical output consumes the
  compose result directly (`engine/lib.rs:5417-5422` `push_frame(&vcanvas)`), and a vertical in-process
  encoder consumes the same compose via `set_encode_pts` (`:5289-5292`). So the ring is
  preview-only in every configuration.
- The editor's mapping is independent of the texture: `engineBridge.canvasSize()` is the *plan* canvas
  (`ui-qt/PreviewPanel.qml:121-138`), and the vertical layout is authored against the plan canvas in
  the engine (`scene.vertical_layout_in(item, group, canvas, main)`,
  `ferrous-engine/src/lib.rs:6978`). **But** `PreviewPanel.qml:369` and `:372-379` use
  `verticalBridge.canvasWidth` — which is the **ring texture width**
  (`ui-qt/verticalpreviewcontroller.h:73`, set from the acquired `preview.width`,
  `verticalpreviewcontroller.cpp:555-556`) — as the plan width for the TikTok LIVE zones
  (0-220 top / 1460-1920 bottom). A display-sized ring would silently move those guides.
- `compose_vertical` never calls `scale_transform` (`engine/lib.rs:6934-7027`), so a smaller vertical
  canvas composes the vertical layout at plan coordinates — the same defect as B3 item 1.

**Size.** 1080×1920 = 2.07 Mpx per compose at 30 fps = 62 Mpx/s, 3 ring slots × 8.29 MB = **24.9 MB**
(23.7 MiB) VRAM. A 360×640 ring would be 0.23 Mpx (9× less fill) and 3 × 0.92 MB = 2.8 MB (−22 MB). The
*measured* vertical compose is only 0.76 ms/frame at 30 fps (`REBUILD-PROGRESS.md:119`), so the time
saving is bounded at ~0.7 ms/frame; the VRAM saving is the real number.

**Class:** **needs-proof** (VRAM falls, fill falls) but **blocked** by the two breakages above and by
the same resize-churn problem as B3. Recommendation: **do not do this**; the vertical path is already
gated (B7) and its measured cost is 0.76 ms.

**Measurement (if it is ever attempted).**
```powershell
pwsh -File tools/vertical-cost.ps1 -Scene animated     # V visible / V closed / both closed
```
plus a screenshot diff of the TikTok zone guides (`ui-qt/build/verify/` capture) and an editor drag
test at 100 %/125 % DPI. **Accept:** vertical compose ms down, VRAM down, guide boxes unmoved,
`vertical-cost.ps1` static row unchanged (8.8 % vs 8.8 %).
**Falsifier:** any guide/placement offset, or a dock resize that rebuilds the generation more than
once.

---

### B7. The vertical CPU-preview path still composes at 60 Hz for a 30 Hz preview (`pcfg.vertical` is not rate-gated) — engine-only, egui-visible

**Metric moved:** vertical compose passes/frame (egui shell with the vertical preview on).

**Evidence.** `engine/lib.rs:5246-5247`: `v_needed = v_outputs || in_transition || (pcfg.enabled &&
pcfg.vertical) || v_shared_wanted` — the CPU preview keeps the vertical canvas composing on **every**
render frame, while `v_preview_soon` (`:5237-5240`) already knows the preview is due on a divisor of
frames. The ring path is gated (`v_ring_only`, `:5264-5272`) but the CPU path is not.

**Size.** With `max_fps = 30` and fps 60: 60 composes/s of 2.07 Mpx instead of 30 — **+0.5
compose/frame**, i.e. the same shape as the studio row (`PLAN-STUDIO-RENDER.md:83`).

**Class:** **no-increase**. **But:** the Qt shell passes `vertical = false`
(`ui-qt/sharedpreviewcontroller.cpp:217-222`), so this only moves the egui shell, which is in soft
maintenance (`CLAUDE.md`, owner decision 2026-12-04). **Do not spend a Qt-PR on it**; fold it in only
if the vertical engine path is being touched anyway.

**Measurement.** egui shell, vertical preview on, `max_fps` 30 vs 60; `main canvas rendered` is not
the metric — watch the vertical compositor's own `compose passes` via `pipe/frame` and
`last_side_gpu_ms`. **Falsifier:** the vertical preview visibly drops to 15 fps (the divisor arithmetic
is `fps.div_ceil(max_fps)`, so 60/30 = 2 exactly).

---

## §C. Five things that look wasteful and must NOT be "optimised"

1. **The canvas→encoder-slot copy and the fact that D1-B is off.**
   `feed_encoders` (`gpu.rs:1607-1669`) copies the canvas into each group's BGRA slot once per
   conversion group; `slot_shared_enabled()` (`:771`) keeps the "compose straight into the slot"
   prototype **opt-in**, and the comment records the measurement: enabling it removed both canvas
   copies and 3D **did not fall** (13.1 % vs 10.5 %) *and* it loses B3 tile reuse
   (`:765-773`). Protected by invariant §7.9 (one composition feeds all outputs) and by that
   measurement. Do not "remove the copy" without reproducing the A/B.
2. **The damage-tile / static-prefix compose path and its canvas blit out to a ring slot.**
   `damage_plan`/`prefix_plan` (`gpu.rs:4955-5182`) are what make `static` cost 1.00 pass/frame at
   ~1.0-1.2 ms (`PLAN-STUDIO-RENDER.md:68`). When tiles are active the ring path deliberately composes
   into the persistent canvas and blits it out (`gpu.rs:5308-5311`, `5456-5468`) — making the tile
   compose draw into the rotating ring slot instead would need 3 frames of tile history. Protected by
   the `damage_tiles_*` tests (`gpu.rs:8778-9100`) and invariant §7.5/§7.9.
3. **Two NV12 passes (`fs_y`, `fs_uv`) at half-res chroma.** `gpu.rs:6978-6995`. Collapsing them to
   one MRT pass would 4× the chroma texel writes or change the read-back layout (A5). Protected by
   `nv12_matches_a_reference_conversion` (`gpu.rs:7192`) and the NV12 row/stride handling
   (`:6955-6956`, `:6200-6272`).
4. **`preview_target_due`'s "one frame per generation" exception and the program target having no
   held gate.** `engine/lib.rs:4022-4030`, `:4654-4663`. Both encode a measured failure (a held gate
   latched the pane to **6 fps**; without the exception a generation is never acquirable). Protected by
   `a_preview_compose_leaves_the_program_picture_and_counters_alone` (`gpu.rs:10817`) and the shell's
   own comments (`sharedpreviewcontroller.cpp:147-160`). Do not simplify either.
5. **`shrink_sample`'s n×n footprint average and the ring's 3 slots + staged fences.**
   `gpu.rs:425-446` (replacing it with a bilinear tap makes thin lines vanish — the comment and
   `downscaling_averages_instead_of_skipping_pixels`, `gpu.rs:7743`, protect it);
   `choose_slot`/`prepare` (`shared.rs:234-247`, `:655-695`) keep the producer off the CPU-wait and
   satisfy §7.3 ("fences, not sleeps"). Do not add a CPU wait to "simplify" the ring, and do not
   reduce the ring to 2 slots (one late Qt frame plus jitter, `shared.rs:270-272`).

---

## §D. First measurements to run (in this order)

Baseline first, one binary, 3 runs each, pane fully unoccluded, `PriorityClass High`
(`pipeline-budget.ps1` already sets it).

```powershell
$env:FERROUS_PERF_LOG = "1"; $env:FERROUS_GPU_STATS = "1"

# 1. Encode/program + studio baseline (the reference for A1/A3/B4).
cargo run --release -p ferrous-engine --example render_bench -- 10 gpu light
cargo run --release -p ferrous-engine --example render_bench -- 10 gpu studio

# 2. The same rows through the budget harness (catches regressions in work mean and VRAM).
pwsh -File tools/pipeline-budget.ps1 -Scenes light,static,filters,4k,encode -Runs 3

# 3. Live GPU attribution, program pane visible vs closed (A1/B1/B2).
pwsh -File tools/gpu-probe.ps1 -Launch

# 4. Vertical (B6/B7): the three states, engine's own compose time and the dock's rate.
pwsh -File tools/vertical-cost.ps1 -Scene animated -Seconds 20

# 5. Encode-path rows on the real app (A1/A2): 3D/VideoEncode from the app pid's engine
#    instance, INVALID if no session/VideoEncode == 0. Add -Rows nvenc-d1b for the copy A/B (§C1).
pwsh -File tools/gpu-encode-budget.ps1 -Rows x264,nvenc -Seconds 40
```

For the *unheld* ring (B2's "requested but nobody reads it" state) the projector rows already model
it: `pwsh -File tools/pipeline-budget.ps1 -Projectors` (and `FERROUS_BENCH_PROJECTOR_PREWARM=1` for the
enabled-but-unheld variant, `render_bench.rs` module docs).

Record, per run: `pipe/frame` line (`gpu.rs:319-374`) — compose passes, layer draws, filter passes,
nv12 passes, canvas copies, slot copies, readbacks (bgra), ts resolves/reads, encode submits,
repeats, skipped, prefix hits/misses/builds, damage tiles %, sessions, VRAM (encoder/nv12/spare);
`perf:` line (`engine/lib.rs:526-560`) — fps, work avg/p95/max, gpu wait avg, missed, per-stage ms,
GPU per pass; and from `gpu-probe`/Task Manager — 3D, Copy, VideoProcessing, VideoEncode %, dedicated
VRAM.

**Acceptance thresholds (proposed, to be confirmed by the owner):**
- compose passes **exactly** as predicted (studio unheld 1.00, studio held 30 fps 1.50, light 1.00);
  a value near 2.00 at 30 fps means the preview ignores its rate gate;
- no candidate may raise any engine's % or VRAM at the same fps and scene (`GPU-BUDGET.md` §3.5);
  3D noise on this box is ±2 pp per run (`GPU-BUDGET.md:100`), so use ≥3 runs and the engine's own
  ms where possible;
- work mean within ±3 % when the candidate is not aimed at it (`PLAN-STUDIO-RENDER.md:74-76` shows
  ±5 % run-to-run noise on this machine);
- `lagged`/`missed` = 0 in every row; `gpu wait avg` must not rise;
- any picture change needs SSIM/VMAF against the same source (`docs/BENCHMARKS.md`), and any change
  to a preview picture needs a captured frame from `--verify` compare.
