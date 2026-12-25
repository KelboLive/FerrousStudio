# The preview's GPU cost: what is 3D-engine time, and what can leave the 3D engine

**Date:** 2026-12-09. **Branch:** `perf/preview-cost` (worktree of `ui/modern-shell` at `baba03a`,
version 1.1.6). **Machine:** RTX 4070 Ti SUPER, driver 621.01, 2560x1369 window (the owner's layout).
**Shape measured:** one moving 1080p source, the preview pane open, **no output attached**.

This document exists because the metric changed. `gpu busy ms/s` (`FERROUS_PERF_LOG=1`) is the
app's own timestamped work: it is honest, but it is not what competes with a game. While gaming the
**3D engine** is saturated, so the number that matters is **how much 3D-engine time this app
takes**. A copy or a video-processor blit of the same duration costs nothing, because the copy and
video engines are idle. Everything below is split by engine; the contention figure is 3D **only**.

## 0. The answer in one paragraph

With the preview at its default 15 fps and no output, the app's own 3D-engine time is about
**1.8 ms/s** (0.18 % of the 3D engine): **0.45 ms/s** composing the programme, **0.30 ms/s** the
preview downsample, and **1.06 ms/s** the egui UI pass. The capture copy, the preview read-back and
the ring publication are copy-engine work (0 ms of 3D). The present itself is outside every app
timestamp: DWM composites the window on its own 3D context and it is not ours to account for, only
ours to make rarer or smaller. The surprising measured result is that **composing the preview at
pane width is not a 3D saving** for a full-size source: at 480 the compose costs 0.06-0.07 ms because
the 1920x1080 source is minified 4x, while composing at 960 and downsampling costs 0.03 + 0.01 =
0.04 ms. The preview pass itself is a constant ~0.01-0.02 ms at every size. The biggest lever is
therefore the policy that picks the compose size, not the pass, and the second is the present rate.

## 1. The per-stage table, split by engine

Owner's shape, 15/s preview, no output. `ms/s` is milliseconds of that engine per wall second.
"Passes" is per *composed* frame (rows 2-3) or per present (rows 5-6); at 15/s the engine composes
0.25 times per render-loop frame.

| # | Stage | Size / volume | Passes | **3D** | Copy | Video | How measured |
|---|---|---|---|---|---|---|---|
| 1a | Capture copy (DXGI) | 8.29 MB | 1 copy | **0** | 8.29 MB | - | `AUDIT-PREVIEW`/`ATTRIBUTION`; the copy engine does not contend |
| 1b | Capture (WGC held) | 0 bytes | 0 | **0** | 0 | - | the held-frame path (B2), docs |
| 1c | Source upload | 0 (GPU capture) | 0 | **0** | 0 | - | a shared texture is sampled; no upload |
| 2a | Compose, owner's 15/s | 1920x1080 | 1 | **0.45** | - | - | `GPU per pass: main canvas 0.03 ms` x 15/s |
| 2b | Compose, same app at 60/s | 480x270 | 1 | **3.9** | - | - | `main canvas 0.062-0.07 ms` x 60/s |
| 3a | Preview pass, 15/s | 1920 -> 480x270 | 1 | **0.30** | - | - | `preview pass 0.02 ms` x 15/s |
| 3b | Preview pass, 60/s | 480 -> 480 (1:1) | 1 | **~0** | - | - | `preview pass 0.00 ms` x 60/s |
| 4 | Preview read-back (CPU path only) | 0.5-2.1 MB | 1 | **0** | 0.5-2.1 MB | - | `read-backs 1.00/frame`; the shared-device shell has none |
| 5 | egui UI pass | 2560x1369, 14.0 MB | 1 per present | **1.06** | - | - | the app log: `ui 1.06 ms/s` at 15 passes/s |
| 6 | Present / DWM | 14.0 MB | 1 per present | *not ours* | - | - | outside every timestamp pair; see 6 |
| | **Total 3D, ours** | | | **1.81** | | | sum of 2a + 3a + 5 |
| | Total at 60/s, pane-width compose | | | **8.1** | | | 2b + 3b + UI at 60/s |

Only row 2a/2b, 3 and 5 are 3D. Rows 1 and 4 do not contend with a game; the video engine (VP,
NVENC, decode) does not either. `gpu busy` for the 60/s, 480 compose run was **6.29 ms/s**, of which
**3.9** is the compose and **~2.4** is the preview read-back copy — a concrete example of why the
app's `gpu busy` is not the contention number.

**Qt shell, same shape.** The Preview dock consumes the **program ring** (`EngineBridge::
previewSharedRing` requests `CanvasTarget::Program` at the compositor canvas size), not the preview
target and not `PreviewPass`. The engine composes at 1920x1080 and copies the canvas into a 3-slot
ring (`canvas copies 1.00/frame`, copy engine); the pane then samples that 1920 texture into a
~480 pane inside QML's render pass. So the Qt pane's 3D is: engine compose **0.03 ms per published
frame** (0.45 ms/s at 15), plus a **4x texture minification inside the UI pass that no engine
timestamp covers**. That hidden sample is the Qt counterpart of the egui preview pass, and it is
larger: it reads a 1920 texture sparsely at 480, exactly the minification pattern measured in §2.

## 2. The compose-size result (the one that reverses an assumption)

`render_bench` now has a `preview` row (preview is the only consumer) and `preview-base` (same, with
a program ring forcing the canvas to base). `compose GPU` is the **main canvas** timestamp pair; the
preview pass has its own pair. A 7-8 s run each, 2 s warm-up, GPU 2-6 % whole-card, no other Ferrous
process, sequential.

| compose size (1080p source) | main pass ms | preview pass ms | total 3D ms/frame | read-back |
|---|---|---|---|---|
| 320x180 | 0.10 | 0.00 | 0.10 | 0.5 MB |
| 480x270 | 0.062-0.07 | 0.00 | 0.06-0.07 | 0.5 MB |
| 640x360 | 0.03 | 0.01 | 0.04 | 0.9 MB |
| 960x540 | 0.03 | 0.01 | 0.04 | 2.1 MB |
| 1280x720 | 0.02 | 0.01 | 0.03 | 3.7 MB |
| 1920x1080 | 0.03 | 0.02 | 0.05 | 8.29 MB |

The main pass gets **more expensive as the canvas gets smaller**, until ~1280. A still-colour control
(`static` layout) costs 0.01 ms at both 480 and 1920, so this is not "small passes are slow": it is
the full-screen 1920x1080 layer being **minified**. At 1:1 a 128-byte cache line serves 32 output
pixels; at 4x minification the same line serves ~8 texels and each output pixel's footprint strides
across lines, so the small canvas reads *more* texture bytes than the large one. The shader's
area-average taps are exact texel centres, so the 480 compose is not buying a cheaper picture
either: it pays more for a worse sample.

Consequences:

- **"Compose at half the pane width and upscale" is falsified.** 240x135 costs more than 480 (the
  trend from 320 -> 480 -> 640 is monotonic), and the upscale is another pass. Do not do it.
- **"Compose at half the source width, then downsample" is the cheap shape.** 960 + a 2x area pass
  measured **0.03 + 0.01 = 0.04 ms/frame**, against **0.06-0.07** for the 480 compose. That is a
  **~40 % cut** of the preview's 3D for the same pane size, with a *better* picture (4 samples per
  output pixel instead of a sparse bilinear tap). It costs 2.1 MB of canvas instead of 0.5 MB.
- **The P0-6 size gate has a blind spot.** At a capped rate (<= 20 fps) the canvas shrinks back to
  base between preview frames and the preview is composed at **1920**, not at the pane width
  (`preview 480 @15` reports `compose 1920x1080`; at 30 it stays 480 because the shrink waits two
  frames). At 15 fps that is *cheaper* in 3D (0.03 + 0.02 = 0.05) than a 480 compose, but it means
  the canvas size churns and the 3D cost is not what the pane width predicts. The size policy should
  pick the cheapest 3D size, not the pane width.

## 3. The preview pass, and moving it to the video engine

The pass is one full-screen quad with up to 4x4 bilinear taps (`PREVIEW_SHADER`), drawn into an
RGBA8 texture. Measured with its own timestamp pair (added for this report):

| output | source -> output | preview pass |
|---|---|---|
| 480x270 | 1920 -> 480 (4x) | 0.02 ms |
| 960x540 | 1920 -> 960 (2x) | 0.01 ms |
| 1920x1080 | 1:1 | 0.02 ms |
| 480 (compose 480) | 1:1 | 0.00 ms |

So the pass is **~0.01-0.02 ms regardless of size**: the tap count and the pixel count cancel. At
60 fps that is 0.6-1.2 ms/s of 3D; at 15 fps 0.15-0.30.

**The video-processor alternative, measured.** `preview_vp_bench` (new, standalone, D3D11) runs the
same reduction with `VideoProcessorBlt` (`OPTIMAL_QUALITY`, RGB full-range in and out) and compares
the picture to the shader's exact box kernel on a deliberately hard card (1-px checker + frequency
sweep + gradient):

| source -> output | video engine (upper bound) | single submit+wait | vs the box kernel |
|---|---|---|---|
| 1920 -> 480 (4x) | **0.0225 ms/blit** (0.035 under load) | 0.486 ms | **PSNR 25.66 dB**, MAE 8.8, max 43 |
| 1920 -> 640 (3x) | 0.0226 ms | 0.495 ms | 18.08 dB |
| 1920 -> 960 (2x) | 0.0225 ms | 0.504 ms | **58.93 dB** |
| 1920 -> 1280 (1.5x) | 0.0225 ms | 0.499 ms | n/a (not an integer box) |
| 1920 -> 1920 (1:1) | 0.140 ms | 0.493 ms | exact |

The per-blit figure is the batched wall time (200 blits queued, one wait) divided by 200, so it
includes the CPU submission: it is an **upper bound** on the video-engine time. It is flat from 480
to 1280 at 0.0225 ms, which says the CPU submit is the floor there; a repeat under other lanes'
load read 0.035 ms, so treat it as 0.022-0.035. The unscaled 1080p blit is GPU-bound at 0.14 ms, so
the scaled ones are certainly below 0.0225.

At 2x the VP is near-exact (58.9 dB). At 4x it is a visibly different kernel: it keeps more
high-frequency energy than the 4x4 box, which on this card means aliasing (25.7 dB against the box;
a raw point sample scores 16.1 dB, so the VP is much better than nearest but not a box). On ordinary
content the difference is smaller, but a preview is a reference picture and the box is the better
one. The blit costs **at most 0.0225 ms of video-engine time**, the same order as the 3D pass it
would replace; the single-round-trip latency is 0.49 ms, so a VP path must be pipelined (submit, do
not wait) like the encoder fabric, not waited on per preview frame.

**Verdict:** the VP is a genuine way to take the preview downsample off the 3D engine at equal
duration, but the picture is worse on high-frequency detail and the integration is real (D3D11
interop, a shared output texture the window can sample, a fence). At 15 fps it frees only
**~0.30 ms/s** of 3D; at 60 fps **~1.2 ms/s**. It becomes interesting only combined with a
VP-scaled *source*, which would also remove the minification penalty of §2 (up to ~2.4 ms/s at 60).

## 4. Can the preview pass be removed when the compose is already the pane size?

Ownership today:

- the **egui** shell samples the compositor's `PreviewPass` texture through `window_preview()`; it is
  Rgba8 and the canvas is Bgra8, and the shell registers the preview texture, never the canvas;
- the **Qt** shell samples the program **ring** (a copy of the canvas at base) and never uses
  `PreviewPass`;
- the canvas is also what the encoder slot copy, the NV12 pass, the ring publication and the damage
  tiles read, so a direct canvas-as-preview would have to be gated on "preview is the only consumer"
  (exactly the shape measured here) and on a format-compatible view.

In the preview-only shape the pass is **1:1**, so removing it saves **0.00-0.01 ms/frame** (sub-10 µs
at 480). It is real redundancy, but it is not worth an ownership change on its own; it falls out
nearly free if the compose is ever retargeted to write the preview texture directly. The Qt shell's
redundancy is different and larger: it publishes a full 1920 ring for a 480 pane, so the pane's
minification happens in QML instead of the engine's area pass.

## 5. Publication rate: 10, 15, 30, 60

Measured with the same layout, one consumer, 8 s per point. "3D" is engine passes only; the UI pass
is separate and scales with the same present rate.

| rate | egui preview, compose 480 | egui 3D ms/s | Qt program ring (1920) | ring 3D ms/s | read-back bytes/s (CPU path) |
|---|---|---|---|---|---|
| 60 | 0.062-0.07 ms/frame | **3.9** | 0.03 ms/frame | **1.8** | 30 MB/s |
| 30 | 0.07 ms/frame | **2.1** | 0.03 ms/frame | **0.9** | 16 MB/s |
| 15 | 0.05 ms/frame (base + pass) | **0.75** | 0.03 ms/frame | **0.45** | 7.5 MB/s |
| 10 | 0.05 ms/frame (base + pass) | **0.50** | 0.03 ms/frame | **0.30** | 5 MB/s |

Going 60 -> 15 is a **3.15 ms/s** saving on the egui shape and **1.35 ms/s** on the Qt shape of
engine 3D, plus the UI pass falls from ~4.2 to ~1.06 ms/s. The picture cost is temporal: motion is
sampled every fourth frame. 30 fps is the smoothest point that still halves the cost; below 20 fps
the canvas also starts shrinking back to base (see §2). This lever already exists
(`ui.preview_max_fps`, default 30; the owner runs 15) and is the single largest 3D reduction
available without touching the pipeline.

## 6. The present: what is measurable, what is ours

The egui frame's own pass is measured (`ui` in `gpu busy`): **0.0707 ms/pass** at 2560x1369
(`1.06 ms/s` at 15/s). It is a full-window pass: egui has no partial redraw, so **a frame that only
changes the preview texture still repaints every UI shape and clears 14.0 MB**. There is no "just
update the preview" frame.

The present itself (acquire the swapchain image, `Present`, DWM's composition) has **no app render
pass and no timestamp pair**. eframe measures the acquire/present wait as `vsync_sec` and then
subtracts it from the reported frame time, so it never reaches the log. The only external signal is
the per-process Windows "GPU Engine" counter, which is **scheduled time**, not execution: tonight's
session read 25-86 % while the app's own 3D work was 2.2 ms/s (`GPU-BUDGET.md` §6). It cannot be
used as the contention number.

What is ours to reduce:

- **the present rate** (the same 15 vs 30 vs 60 as §5);
- **the window area**: DWM composites the window's pixels on its own 3D context; halving the window
  area halves that fill. 2560x1369 = 14.0 MB per present; at 15/s that is 210 MB/s of DWM fill, at
  60/s 840 MB/s. At the 4070 Ti's fill rates that is an **estimate of 0.02-0.05 ms of 3D per
  present** (0.3-0.75 ms/s at 15, 1.2-3 ms/s at 60), charged to `dwm.exe`, not to us. It is an
  estimate, not a measurement: no per-window DWM timestamp exists. The basis is one full-window
  textured quad per present at the card's measured fill rate.
- **whether an egui frame that only redraws the preview needs a full UI repaint**: yes, today.
  Making it a child swapchain or a separate window is a composition change (airspace, DPI, input)
  and out of scope for this round.

## 7. Ranked: what is reducible, and what it needs

Savings are **3D-only**, at the stated rate; copy/video costs are listed because they decide whether
a move is worth it.

| rank | change | 3D saving | needs | risk to the picture | confidence |
|---|---|---|---|---|---|
| **1** | **Publish the preview at 15 fps, not 30/60** (already the owner's setting; make 30 the ceiling on battery/low-power and document 15) | 60 -> 15: **3.15 ms/s** (egui), 1.35 (Qt), plus ~3.1 ms/s of UI pass | `ui.preview_max_fps`; no code | motion sampled every 4th frame; unchanged programme/recording | **measured** |
| **2** | **Floor the compose at ~2x the pane width (960 for a 480 pane), downsample the rest** instead of composing at pane width | 480 compose: 0.07 -> **0.04 ms/frame**, i.e. **1.8 ms/s at 60**, 0.45 at 15 | the P0-6 size policy (`compose_size`) plus a preview texture 2x the pane; no new pass | **none**: more samples per output pixel than the minified compose; canvas 2.1 MB vs 0.5 MB | compose and pass measured separately; the combined row is arithmetic on two measured numbers |
| **3** | **Move the preview downsample to the video engine (VP)** | **0.02 ms/frame** → 1.2 ms/s at 60, 0.30 at 15; with a VP-pre-scaled source up to ~2.4 ms/s at 60 (removes §2's minification too) | a D3D11 VP path, a shared output texture the window can sample, a fence; pipelined (single wait is 0.49 ms) | VP kernel aliases more at 3-4x: 25.7 dB vs the box on a hard card, 58.9 dB at 2x | VP timing (upper bound) and PSNR measured |
| 4 | **Skip the 1:1 preview pass** when compose size == pane size (egui only) | 0.00-0.01 ms/frame at 480, up to 1.2 ms/s at 1920 | compose into the preview texture / hand the canvas view; gate on "preview is the only consumer"; format RGBA/BGRA | none if gated; ownership: encoder/ring/NV12/damage all read the canvas | pass time measured; ownership read from the code |
| 5 | **Qt: publish a pane-sized preview ring (or a 2x pane tile) instead of minifying the 1080p program ring in QML** | unmeasured 3D inside the QML pass; removes a 4x minify from the present and 23.7 MB -> 0.5 MB of ring | the `Preview` target at a pane size, which the ring protocol already supports (`width`/`height` hints); or a second ring | the pane would sample a smaller picture; same reference-quality argument as §2 | **not measured** (no QML-pass timestamp); the engine side is measured |
| 6 | **Capture via WGC held frames** (already the default path where available) | **0** 3D either way; removes 8.29 MB/frame of copy | none (B2) | none | docs + counters |
| 7 | **Passthrough: sample the capture texture directly when it is the only layer** | 0.45 ms/s at 15 (the whole compose) | a "no overlays, no filters" gate; a shared-texture sample path | wrong picture the moment there is an overlay, filter, transition or scene item; not a general path | compose measured; path not built |

Falsified by measurement, so do not spend time on them:

- **"compose at half the pane width and upscale"**: smaller canvases cost *more* 3D (0.10 at 320,
  0.07 at 480, 0.03 at 640+) because the source minification dominates. The upscale is another pass.
- **"the preview pass is the cost"**: it is ~0.01-0.02 ms at every size. The compose size is the
  variable.
- **"`gpu busy` is the contention number"**: at 60/s it read 6.29 ms/s while the 3D passes were 3.9;
  the difference was the read-back copy on the copy engine.

## 8. Not reducible, and why

- **The programme has to be composed.** One pass at the consumer size, 3 layers, **0.03 ms** at
  1080p (0.02-0.03 across runs). At 15 fps that is 0.45 ms/s; it is the floor of showing a
  (different) programme picture. Nothing can make it zero while the picture changes.
- **A visible preview must show the programme.** Occlusion/minimise/idle are already skipped
  (`preview_target_due`, `MainDemand`, C5); a moving picture with the pane visible cannot skip the
  compose.
- **The egui UI pass.** 0.0707 ms per present on a 2560x1369 window; egui repaints the whole window
  for any change. Only a lower present rate or a smaller window reduces it; a preview-only partial
  redraw does not exist.
- **The present/DWM composite.** Not measured by any app timestamp; DWM's 3D is charged to DWM. Ours
  to reduce only by rate and area (§6).
- **The capture's own copy** is the source's size (8.29 MB at 1080p). WGC's held path already makes
  it zero; on the copy engine it never contends with a game either way.
- **Filters the user asked for** run at source size and are the user's product decision.
- **NVENC, BGRA->NV12 conversion and decode** are video/encode engine work; they do not contend.
- **The preview downsample's *existence*** (one sample of the programme at a smaller size) is
  inherent; only its engine can move (rank 3) or its input can be cheaper (rank 2).

### The floor

At the owner's shape (1080p moving source, 480 pane, 15/s, 2560x1369 window, no output):

**3D ours = 0.45 (compose) + 0.30 (preview downsample) + 1.06 (UI) = 1.81 ms/s ≈ 0.18 % of the 3D
engine.**

- engine-only floor: **0.75 ms/s** (compose 0.03 ms + preview 0.02 ms, 15 times a second);
- with rank 2: **~0.60 ms/s** (compose 0.04 x 15; the pass moves into the compose's extra pixels);
- with rank 3: **~0.45 ms/s** of 3D (the downsample's 0.30 leaves for the video engine).

The UI pass and DWM are the rest and are not preview work. At 60 fps the same shape is ~8 ms/s of
3D, of which 4.2 is the UI pass and 3.9 the pane-width compose; there, rank 2 and rank 3 are worth
~1.8 and ~1.2 ms/s respectively.

## 9. What was added, and how to reproduce

Instrumentation (measurement only; no behaviour change):

- `crates/ferrous-render/src/gpu.rs`: the preview render pass now writes its **own timestamp pair**
  (`PREVIEW_TS_*`), gated by `timestamps_on()` exactly like the existing pairs, read into
  `perf_preview_ms` and handed out by `take_preview_perf_ms`. The perf log's `GPU per pass` gains
  `preview pass`.
- `crates/ferrous-engine/src/lib.rs`: `GPU_PASSES` gains `preview pass` (six entries); the `gpu busy`
  line is unchanged, so existing log parsers still match.
- `crates/ferrous-engine/examples/render_bench.rs`: new `preview` and `preview-base` rows with
  `FERROUS_BENCH_PREVIEW_WIDTH`, `FERROUS_BENCH_PREVIEW_FPS`; the row prints the compose size,
  passes, copies, read-backs and the main-pass GPU.
- `crates/ferrous-engine/examples/preview_vp_bench.rs`: the standalone D3D11 video-processor
  downsample (timing + PSNR against the shader's box kernel).

```powershell
$env:FERROUS_PERF_LOG = "1"
$env:FERROUS_LOG_DIR = "<fresh dir>"
render_bench 8 gpu preview --warmup 2                     # 480 pane at 60
$env:FERROUS_BENCH_PREVIEW_WIDTH = "960";  render_bench 8 gpu preview --warmup 2
$env:FERROUS_BENCH_PREVIEW_FPS = "15";     render_bench 8 gpu preview --warmup 2
render_bench 8 gpu preview-base --warmup 2                # ring forces base, pass measured
$env:FERROUS_BENCH_RING_FPS = "15";        render_bench 8 gpu ring --warmup 2
render_bench 8 gpu static --warmup 2                      # still-colour control
# read the engine log's last `perf:` line: `GPU per pass: main canvas ... preview pass ...`
preview_vp_bench                                          # video-engine time + PSNR
```

## 10. Caveats and honesty

- **The GPU was quiet for the measured runs**: whole-card `nvidia-smi` 2-6 %, no other Ferrous
  process, runs sequential, 2 s warm-up discarded. (One first-after-build 1280 run had seven late
  frames and a 52 ms max; it was repeated clean and is not used.)
- **The app was not relaunched.** The UI-pass number is from the owner's 2026-12-09 session log at
  this commit (`docs/archive/HUNT-PRESENT.md` §0/§7: `ui 1.06 ms/s` at 15/s, 0.0707 ms/pass at
  2560x1369). It is the app's own counter, not an estimate.
- **The `render_bench` preview is the CPU read-back path** (there is no window in a bench), so its
  `read-backs 1.00/frame` and the copy it adds to `compose total` are **not** in the shared-device
  egui path. The 3D numbers (main pass, preview pass) are unaffected: each has its own timestamp
  pair. The read-back is listed as copy-engine work and excluded from the 3D totals.
- **The combined "960 compose + 480 pane" row is arithmetic on two measured numbers** (compose 960 =
  0.03, pass at 480 = 0.02; a 960->480 2x pass measured 0.01), not a single build of that policy. It
  is labelled as such in the ranking.
- **DWM's present cost is an estimate** with its basis stated; no per-window DWM timestamp exists.
- The test card in `preview_vp_bench` is deliberately adversarial (1-px checker + frequency sweep);
  the 25.7 dB at 4x is the worst case for the VP, not a typical game frame.
