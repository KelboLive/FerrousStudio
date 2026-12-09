# PERF-3D-ENGINE — how much 3D engine the UI costs, and how little it can be

Date: 2026-12-09 (branch `perf/ui-3d-cost`, worktree `fs-ui-3d`, off `ui/modern-shell`).
Method: read-only code hunt + a headless GPU/CPU bench. **No app launch** (owner had one running);
no behaviour change. Every number is marked **measured**, **derived** (arithmetic from measured
inputs) or **estimate**. The app numbers are the owner's 2026-12-09 00:53–01:35Z session as recorded
in [`HUNT-PRESENT.md`](HUNT-PRESENT.md) (window 2560×1369 pt @ 1.00×, `theme=glass glass=2`,
`preview_max_fps=15`, GPU preview on); the bench numbers are this session, on the same box
(RTX 4070 Ti SUPER, DX12, 2640 of 3120 MHz — clocks were not boosted, so add ~18 % for a boosted
card), and the harness is `tools/ui3d-bench` (a detached crate; it is not part of the workspace and
adds nothing to the app's dependency graph).

---

## 0. The answer

**The UI's own 3D execution is about 1.1 ms per second of wall clock at 15 redraws/s (measured by
the app's own probe), and about 3.0 ms/s while interacting at 42/s.** That is 49 % of the app's whole
instrumented GPU time (`gpu busy` 2.17 ms/s) at idle and ~70 % of it while interacting — the rest is
the canvas compose. It is a *small* number: 0.1–0.3 % of one 3D engine.

**DWM's composition of the same window is the other half of the UI/present cost and it is not in any
app counter.** Its shape is one full-window read+write per present, measured here at the same size as
0.03 ms (a proxy, §6), i.e. ~0.5 ms/s at 15 presents/s. So the UI+present 3D footprint is
**≈1.5 ms/s idle, ≈4.2 ms/s interacting** — of which a quarter to a third happens in `dwm.exe`, on
the game's engine, where no pass counter can see it.

**Redraws and pixels both matter, and neither alone is the lever.** A pass costs
`~1.5 µs + ~9 µs per megapixel` (measured, §2). The window is 3.5 Mpx, so one redraw is ~0.032 ms;
at 15/s that is 0.5 ms/s of pure fill and the rest of the app's 0.071 ms/pass is geometry and
texture reads. Halving the window area halves it; halving the redraw count halves it. The redraw
count is the cheaper lever because **most of the redraws do not need the UI to change at all** (§3).

**How little can it be:** the UI's own contribution can fall from 1.06 ms/s to ~0.05–0.1 ms/s by
drawing the preview on its own surface (one level below "a smaller window"). Absent that
architecture change, the realistic floor is ~0.5 ms/s (the preview's 15 presents a second, which the
user asked for) plus whatever the UI itself needs to redraw, which for a still layout is ~1 Hz.

| | today (measured/derived) | floor (derived) |
|---|---|---|
| UI pass, 15 redraws/s | 1.06 ms/s | ~0.05 ms/s (UI at its own rate) |
| UI pass, 42 redraws/s | 3.0 ms/s | ~1.2 ms/s (input-driven redraws only, minus preview) |
| DWM composite of the window | 0.3–0.5 ms/s | ~0.2–0.4 ms/s (preview-sized) |
| present (queue op, no shader) | 0 execute | 0 |
| tessellation (CPU, not 3D) | 1.2–2.3 ms/s | ~0 |

---

## 1. What the UI puts on the 3D engine — the inventory

The shell owns exactly one GPU pass: egui's render pass into the swapchain image. Everything the
window shows — every dock, the tab bars, the status bar, the mixer strips and their meters, the
preview texture, the app's own top bar, the glass backdrop — is triangles in that one pass. The
window's *title bar* and frame are not the app's: DWM draws the non-client area and composites the
finished window.

Order within one eframe frame (eframe 0.37 + egui-wgpu 0.37):

| # | step | where | engine | in the `ui` probe? | cost basis |
|---|---|---|---|---|---|
| 1 | `Context::run` — layout + paint all panels | app code | CPU | no | **measured** 0.08–0.15 ms/frame for an 11.3k-vertex mix (min of 60, §2) |
| 2 | `egui_ctx.tessellate(shapes)` | eframe `wgpu_integration.rs:822` | CPU | no | included in 1 |
| 3 | glass backdrop mesh build: 1 full-window rect + 3 falloff meshes (363 verts, 600 tris) | `theme.rs:962-1015`, called at `mod.rs:1594` | CPU | no | **measured** 10 µs/frame (§5) |
| 4 | texture uploads (`textures_delta.set`) | `winit.rs:566-578` | copy engine | **no** (before the pair) | **0** with the shared window device (`program preview: 0.0 uploads/s`) |
| 5 | vertex + index upload: whole buffer rewritten every pass | `renderer.rs:1015-1095` | copy engine + CPU memcpy | **no** | **measured** 419 KiB/pass for the 11.3k-vertex mix → 6.3 MB/s at 15/s, 17.6 MB/s at 42/s |
| 6 | acquire the swapchain image | `winit.rs:594-601` | CPU wait on DXGI | **no** | measured by eframe as `vsync_sec`, then discarded (`wgpu_integration.rs:901`) |
| 7 | **the egui render pass**: `LoadOp::Clear` over the window + all triangles + the backdrop + the preview quad | `winit.rs:684-748` | **3D** | **yes** | **measured** 0.0707 ms/pass at 15/s (`ui` 1.06 ms/s); bench floor + increments in §2 |
| 8 | `queue.submit` | `winit.rs:756-764` | CPU | no | — |
| 9 | `queue.present` — DXGI flip `Present(1,0)`, 3 buffers | `winit.rs:786-793` | **not 3D**: a queue op | no | 0 shader work; the *scheduled* footprint is not execution (§6) |
| 10 | DWM composites the new window frame onto the desktop | `dwm.exe` | **3D, another process** | no | **not measurable from inside**; proxy 0.03 ms/present (§6) |

So: **row 7 is the only 3D row the app owns.** Rows 1–3 are CPU (they decide what row 7 draws),
rows 4–5 are the copy engine, row 9 is a queue operation, and row 10 is real 3D work that belongs to
another process and is therefore outside both `gpu busy` and `ui`.

What cannot be measured from inside the app, at all:

- **DWM's composite** of the window (its read of the window texture, its blend onto the desktop, its
  plane assignment). Another process; charged to `dwm.exe` in every OS counter.
- **The flip present itself.** There is no render pass to bracket, and eframe measures the acquire
  wait and throws it away. `gpu-probe` and PIX can see the present event, not its cost as execution.
- **The scanout/bandwidth side of a presented frame** — the swapchain buffer ceasing to be
  L2-resident and becoming a scanout surface. That is why the pass measures cheap (§2) and the
  frame is not free.
- **Anything about the game's frames** that were delayed by the app's presents. That is scheduling
  latency, not utilisation, and it is exactly the quantity Task Manager's GPU graph reports
  (`GPU-BUDGET.md` §6). The only in-app proxy is the 3D-scheduled counter of the whole process,
  which a present queue inflates by an order of magnitude.

---

## 2. The cost model, measured

`tools/ui3d-bench` opens a headless DX12 device (no window, no surface), tessellates a shape mix into
an offscreen `Bgra8UnormSrgb` target the size of the window, and times a batch of 300 passes with a
single encoder-level timestamp pair (fastest of three batches). Timestamps written *inside* a pass
were tried first and discarded: on this driver four full-window layers timed the same as one, i.e.
the query landed at a pass boundary. The batch is 3–25 ms long, so clock granularity is irrelevant.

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
   0.0014–0.0019 for the smaller sizes). This is the clear plus the pass's fixed cost, and it is
   what a redraw costs before a single widget is drawn.
2. **Constant-colour fill is effectively free on this GPU up to 20 full-window layers.** The target
   is 14 MB and the card has 64 MB of L2, so the backdrop's and the panels' solid fills stay
   cache-resident: 20 overlapping full-window solid quads did not move the measurement, and the
   backdrop's four shapes cost less than the bare clear (the driver merges a full-window overwrite
   into the clear). This does **not** mean the fill is free under contention — it means the app's
   constant fills are not what the 3D engine spends, and that a change which trades constant fill
   for texture reads can make the pass *more* expensive (§5).
3. **What does cost is texture reads and draw calls.** A full-window textured quad (the preview at
   full width, or DWM's composite) costs ~0.025 ms at 2560×1369 (~1.8 µs/MB of texture read), and
   the 11.3k-vertex/~200-draw chrome mix costs ~0.02 ms above the floor (~1 µs per 1k vertices,
   dominated by per-mesh draw and scissor setup, not by pixels).

**The app's own number agrees.** `ui` = 1.06 ms/s at 15 redraws/s ⇒ **0.0707 ms/pass**. The bench
says floor (0.010) + chrome (0.020) + a full-window preview texture (0.025) + backdrop (≈0) ≈
0.055 ms, and the real shell has more text, icicle-shaped icons and KDDW tab bars than the stand-in,
so 0.071 is the right order and the right magnitude. Reproducing it exactly needs the real UI, i.e.
one `FERROUS_PERF_LOG=1` run.

**Per-pass upload** (copy engine, outside the probe): 419 KiB of vertex+index for the 11.3k-vertex
mix — 6.3 MB/s at 15 redraws/s, 17.6 MB/s at 42. That is 1 % of a copy engine's bandwidth and a
~0.02 ms CPU memcpy; it is not a lever, but it is why "the pass" is not the same as "the frame".

**Tessellation** (CPU): 0.08–0.15 ms/frame for the same mix (min of 60 warm frames; the box was
under heavy load from other builds, so the mean is useless). At 15/s that is 1.2–2.3 ms/s of UI
thread; at 42/s, 3.8–6.3 ms/s. It is not 3D, but it is the cost of *any* redraw, and it is what a
cached-tessellation change would remove.

---

## 3. What drives redraws, and which of them need the UI to change

From `HUNT-PRESENT.md` §4 (measured rates in the same session) and the code:

| driver | rate | what actually changed | needs, in principle |
|---|---|---|---|
| preview publication (`mod.rs:391-403` → `frame.rs:211-213`) | **15/s idle** | the picture in the preview pane only | the preview texture to be presented; **not a UI change** |
| pointer poll (`frame.rs:217-240`, 50 ms) | ≤20/s | hover state / nothing | full UI (hit tests are whole-frame) |
| **tooltip "pointer moving" re-check** (`vendor/egui tooltip.rs:416-430`, 1/60 s) | **60/s while the pointer moves over any tooltipped widget** | nothing at all — it exists so a frame arrives after the pointer *stops* | nothing; it is a deadline |
| mixer meters (`mixer_dock.rs:105-110`, 33 ms) | ≤30/s while a bar moves | the mixer dock's meter fills | the mixer only |
| mixer edge wake, limiter, Eric, toasts | 16–100 ms | local widgets | local |
| idle tick / 1 Hz floor (`mod.rs:1200-1228`) | 1/s | clocks, status text | full UI |

At 00:59:22 the log's causes were `tooltip.rs:440 | mod.rs:1227 | frame.rs:207` at 42.4/s, so the
interactive rate is a mix of the pointer poll, the mixer and the 60 Hz tooltip re-check; the only
source that is unconditional while the pointer moves over the UI is the tooltip re-check.

**Can egui redraw only the image widget?** **No.** egui has no damage tracking and no partial
redraw: one `Context::run` rebuilds every panel's shape list, one `tessellate` walks all of them, and
one render pass covers the whole window with `LoadOp::Clear`. The only per-region API is
`Context::request_repaint_of(ViewportId)` — per *viewport*, not per rectangle (`egui 0.37
context.rs:2129-2145`). Nothing in the frame can say "only the preview rect changed".

What it would take, in ascending order of work:

1. **Present without re-running the UI.** Cache the tessellated output and re-encode the same pass
   when nothing but the preview texture changed. Saves the CPU (layout + tessellation, 0.08–0.15 ms)
   but **not** the 3D pass or the present — the two items that cost. Not worth it alone.
2. **Draw the preview on its own surface.** A second swapchain on the same HWND/hwnd-level surface
   (DirectComposition visual, or a child HWND) presented by the engine at the preview rate, while
   the UI swapchain presents only when the UI changes. A preview frame then costs a preview-sized
   present + DWM composite instead of a full-window UI pass + full-window composite. This is the
   only option that changes the 3D number materially; it costs airspace work (native child HWNDs
   always composite above QML/egui content — `CLAUDE.md` gotcha) and a present path the shell does
   not own today.
3. **Lower the preview rate** (the user's `ui.preview_max_fps`, default 30, the owner's 15). The
   cheapest possible lever: 15 → 10 is 33 % fewer preview-driven repaints for a slightly choppier
   preview.

Related, already correct: the preview drives repaints **only when a live picture is on screen** and
only when the serial actually changed — `preview_is_live()` (a still image/colour/text scene asks
for nothing) and `sync_preview_config`'s `main_px > 0 / vert_px > 0` gate (a closed Preview dock
publishes nothing, `preview.rs`). So "idle 15/s" is the price of a *visible, live* preview, not of
the window being open.

---

## 4. The window: pixels or redraws?

Both, and they multiply: `3D ms/s ≈ redraws/s × (0.0015 + 0.009 × Mpx)` (measured shape, ms).
For the owner's window:

| | 2560×1369 | 1278×1360 | ratio |
|---|---|---|---|
| pixels | 3.50 Mpx | 1.74 Mpx | 2.01× |
| pass floor | 0.008–0.012 ms | 0.0014 ms | 6–8× |
| full glass frame (bench) | 0.028–0.034 ms | 0.011–0.017 ms | ~2× |
| app probe, per pass | 0.0707 ms | — | — |
| at 15 redraws/s | 1.06 ms/s | ~0.5 ms/s (derived) | 2× |
| at 42 redraws/s | 3.0 ms/s | ~1.4 ms/s (derived) | 2× |

The pass cost is linear in area for the same content (−45 % at 1278×1360, and the bench's
`full_glass` drops from 0.031 to 0.015). The floor does not scale linearly because it is a
fixed-plus-area cost at these sizes. So:

- **a smaller window is cheaper, proportionally to its area** — but the user chose the size;
- **a lower redraw rate is cheaper, proportionally to the rate** — and unlike the size, the rate can
  be lowered without the user noticing anything if the redraws were not needed (§3).

The purchase order is therefore: remove unneeded redraws first (free), shrink the drawing second
(visible), shrink the window last (the user's choice).

---

## 5. Glass: 3 meshes every frame for a static picture — confirmed

`theme::paint_backdrop` (`app/src/theme.rs:962-1015`) is called unconditionally from
`FerrousApp::update` (`app/src/mod.rs:1594`) and, on the glass profile (`glass >= 1`, not
high-contrast), does per pass:

1. `rect_filled(area, t.bg)` — one opaque full-window quad;
2. for each of `PALETTES[1].blobs` (three: `theme.rs:102-104`, radii 0.50/0.42/0.56 × max(w,h),
   alphas 77/41/36): builds a fresh `egui::Mesh` — 1 centre + 3 rings × 40 = **121 vertices, 200
   triangles**, one `Shape::Mesh`.

So **3 meshes + 1 rect, 363 vertices, 600 triangles, 1 830 indices, rebuilt from scratch every pass
for a picture that never changes**. Confirmed in code and reproduced in the bench (identical mesh
code).

Its price, in 3D terms:

| term | value | basis |
|---|---|---|
| CPU: mesh build | **10 µs/frame** | measured (200 iterations) |
| CPU: tessellation of the 3 meshes | inside the 0.08–0.15 ms/frame run | measured |
| GPU: fragment area | **2.42 window-areas**: the opaque bg rect (1.00) + the three disks clipped to the window (1.51 + 1.13 + 2.36 Mpx = 1.42 × 3.50 Mpx) — the outer ring is alpha 0 but still rasterised | derived (numeric integration) |
| GPU: measured pass delta | **within noise (≤0.003 ms/pass, i.e. ≤0.045 ms/s at 15/s)** | measured: 20 overwriting full-window solid quads did not move the pass; the backdrop case is *below* the bare clear |
| colour | 1 draw per blob, same pipeline, no texture changes | measured (verts/indices) |

**The obvious "fix" is a measured regression.** `GPU-BUDGET.md` §2 lists U5 ("bake the backdrop, one
textured quad instead of several full-window translucent meshes") as *allowed*. On this GPU the
benchmark says the opposite: a full-window **textured** quad costs **+0.025 ms/pass** (14 MB of
texture read), while the four constant-colour meshes it would replace cost ~0. Baked, the backdrop
would add ~0.38 ms/s at 15 redraws/s and ~1.05 ms/s at 42 — and it would add a 14 MB texture. Do not
bake it. What would actually help is not drawing the backdrop's *fill* on a performance profile
(U13, already a documented option), or dropping the opaque full-window rect and letting the pass's
clear carry the colour (row 2 of §2: ~0 measured, so this is housekeeping, not a saving).

---

## 6. The present and DWM: the part with no pass counter

What is measured today: `HUNT-PRESENT.md` §3/§8 — `AutoVsync` resolves to DX12 `Fifo`,
`Present(1,0)`, `FLIP_DISCARD`, 3 buffers, and wgpu blocks on DXGI's frame-latency object before each
acquire. `egui-wgpu` brackets the acquire and the present with `Instant` and returns them as
`vsync_sec`, which eframe **subtracts from the frame time and reports nowhere**
(`wgpu_integration.rs:901`). So there is no app number for it, by construction.

What it costs, in the two senses that matter:

**(a) Execution.** Close to nothing in the app: a flip present hands the buffer to DXGI; no shader
runs. The execution that *does* happen is DWM's: it reads the new window content (14 MB at
2560×1369), blends it over the desktop and writes the scanout buffer. The bench measures the same
shape on the same GPU (a full-window textured quad over an opaque base): **0.023–0.038 ms at
2560×1369**, 0.015–0.017 at 1278×1360 — call it **0.03 ms per present**, so **≈0.45 ms/s at 15
presents/s, ≈1.3 ms/s at 42**. This is a *proxy*: DWM's real pass, its plane assignment and any MPO
promotion are in another process and this is the one number in this document that must be
re-measured with `dwm.exe`'s own GPU-engine counters before it is quoted as measured.

**(b) Scheduling.** This is what a saturated game actually feels, and it is far larger than the
execution. The Qt shell on the same box, quiet desktop: **3.9 % mean 3D-engine scheduled time with
the Preview dock shown (30 fps ring), 0.0 % with it hidden** (`GPU-BUDGET.md` §5). 3.9 % of a
second = 39 ms/s over 30 presents = **~1.3 ms of 3D time *scheduled* per present** (estimate: it
assumes the whole scheduled share is present-driven), against 0.03 ms of execution. The rest is
waiting on the flip queue/vblank. The egui shell reads 25–43 % on the same counter
(`GPU-BUDGET.md` §6, `HUNT-PRESENT.md` §0) for exactly this reason.

Consequences a move has to respect:

- **Fewer presents is the only lever that moves (b).** Lowering the frame rate from 15 to 10 removes
  a third of the scheduled windows; a smaller window removes none of them (execution only).
- **`desired_maximum_frame_latency` 2 → 1** removes one queued present from the scheduled window and
  leaves execution unchanged (HUNT-PRESENT §8 item 3). It is a product decision (possible judder),
  and it is the *only* present-path lever available without an architecture change.
- **Nothing in the app can measure DWM.** Any claim about the composite must come from
  `\GPU Engine(*)\Utilization Percentage` on `dwm.exe` with the app visible vs hidden, or GPUView.

---

## 7. Ranked moves

Savings are 3D ms/s at the app's own 0.0707 ms/pass (idle 15/s ⇒ 1.06 ms/s baseline; interacting
42/s ⇒ 3.0 ms/s baseline) on the 2560×1369 window; DWM savings are the §6 proxy. "Visual cost" is
what the user sees change.

| # | move | 3D saved | visual cost | risk | class |
|---|---|---|---|---|---|
| **1** | **Give the preview its own surface** so a preview frame presents a preview-sized swapchain/visual instead of re-running and re-presenting the whole UI. UI swapchain then presents on UI change only. | **idle ~0.6–0.7 ms/s** (the pass minus the preview quad, 14 preview frames) **+ ~0.1–0.2 DWM**; interacting ~1.5–2.0 ms/s | none (the preview keeps 15 fps; the UI still repaints when it changes) | **high**: airspace (native child HWND composites above the UI), a second present path, KDDW/reparent interaction. Needs an experiment branch, not a tweak | needs proof (GPU-BUDGET: architecture) |
| **2** | **Bound the tooltip re-check** `1.0/60.0` → `1.0/20.0` (`vendor/egui tooltip.rs:416-430`, HUNT-PRESENT P1) | **interacting 42 → ~25 redraws/s ≈ 1.2 ms/s**; idle 0 | none: the tooltip's 0.5 s delay cannot tell 20 Hz from 60 Hz, and the app's own pointer poll is 20 Hz | low; vendor patch, one-line, needs a hover A/B (≤20/s vs ~60/s) | allowed (fewer repaints) |
| **3** | **Preview rate: 15 → 10 fps** (or make the default 30 adaptive to a hidden/inactive window — `preview_slow_when_inactive` already exists) | **idle 0.36 ms/s, interacting 0.36** + ~0.15 DWM | preview motion sampled at 10 fps | low; a user setting, already documented as a trade | allowed (fewer presents) |
| 4 | **Stop the preview from *tessellating* the frame it does not change**: cache the tessellated output and re-encode when only the sampled texture is new | 0 ms/s 3D; **1.2–2.3 ms/s of UI-thread CPU at 15/s** | none | medium (cache invalidation across theme/DPI/resize); does not touch the two costs that matter | allowed |
| 5 | **Present latency 2 → 1** | 0 execute ms; removes one queued present from the *scheduled* window (§6b) | none visually, possible judder | low-mechanical, but it is a product decision | needs proof |
| 6 | **Trim the UI's geometry** (icon/mesh caches, fewer draw calls): 11.3k verts ⇒ ~0.02 ms/pass at 2560 | ~0.1 ms/s idle, ~0.3 interacting per 25 % cut | none | low, tedious | allowed |
| — | **Bake the glass backdrop into a texture** (U5) | **−0.38 ms/s at 15/s** (it *adds* 0.025 ms/pass) | none | — | **reject: measured regression (§5)** |
| — | **Drop the glass backdrop's full-window rect; use the clear colour** | ~0 measured (§2) | none | none; only helps GPUs without L2 headroom | allowed, not worth a branch |
| — | **Smaller window** | −45 % of the pass (1.06 → ~0.58 ms/s at 15/s) | everything gets smaller | the user's choice | not a code change |

**Top three.** (1) the preview's own surface — the only move that changes the order of magnitude,
and the one the Qt shell's `TextureItem` already approximates inside one scene graph; (2) the
tooltip re-check bound — free, immediate, and it is what makes "interacting" 42/s instead of ~25/s;
(3) the preview rate — the honest, user-visible knob that removes a third of the presents.

All three together would put the owner's window at roughly **0.4–0.5 ms/s of UI+present 3D work at
idle** (from ~1.5) and **~1.6–2.0 ms/s while interacting** (from ~4.2), with every remaining present
one the user asked for.

Two things that are *not* moves, and should not be proposed: baking the glass backdrop (measured to
cost more), and lowering `desired_maximum_frame_latency` as a performance claim (it changes
scheduling, not execution, and needs the owner's judgement on judder).

---

## 8. What is owed

1. **Re-measure the app's `ui` per pass with the real UI** — `FERROUS_PERF_LOG=1`, 60 s idle with a
   live preview, and read `ui N ms/s ÷ redraws/s`. This document's 0.0707 ms is that number from
   the 2026-12-09 session; the bench brackets it at 0.028–0.055 ms for a lighter stand-in.
2. **Log the pass's vertex and index count** in the existing perf line (one number, `ui` already has
   the sample). The stand-in's 11 306 verts is a guess at the real shell's mix; without it, every
   geometry saving in §7 is an estimate.
3. **Measure DWM** with `\GPU Engine(*)\Utilization Percentage` filtered to `dwm.exe`, app visible
   at 15/s vs minimised, 60 s each. That is the only way to replace §6's 0.03 ms proxy with a
   measurement, and it is the number a "fewer presents" decision turns on.
4. **A/B the tooltip patch** (`POLISH-LEDGER.md` §1 method): hold the pointer over one button, log
   `UI redraws:`. Expect ~60/s before, ≤20/s after, no visual difference in when the tooltip opens.
5. If move 1 is attempted: measure the same four states as `GPU-BUDGET.md` §1 *with the game* on the
   other box, because the whole case for it is scheduling footprint, which no single-box number can
   show.

---

## 9. Reproduction

```powershell
# the cost model (headless; no window, no surface, no app launch)
cd tools\ui3d-bench
cargo run --release
#  prints: adapter, backdrop mesh build time, then per size and case
#           ms/pass, vertices, indices, upload KiB, CPU ms/frame
```

The harness's shape mix is a stand-in (top bar, left rail, program dock with a preview quad, an
8-strip mixer with 12-segment meters, a 12-cell status bar, ~60 text runs). Its vertex count is
printed next to every row so a real mix can be scaled onto it; its purpose is the **cost per
pass/per megapixel/per draw**, not the shell's exact frame. `tools/ui3d-bench` is a detached crate
(`[workspace]` in its `Cargo.toml`): building the workspace does not build it and it is not part of
the app's dependency graph.

