# GPU budget: keeping the graphics card light, judged by real cost

**Status:** binding for every change. §1, §3 and §4 are the rules. §2 and §5 to §7 are the record behind them. The Qt window
they mention was removed on 2026-12-09, so its rows describe code that is gone.
**Written:** 2026-12-03. **Revised:** 2026-12-28 (owner): real GPU cost, not a ban on moving work
from the CPU.

**Rule: the app must stay light on both the CPU and the GPU, leaving headroom for high-framerate
gaming while streaming and recording.** A change may not make the app's real GPU or CPU cost
worse without a measured, recorded reason. A change that removes work is always preferred. A
change that moves work from the CPU to the GPU (or the other way), or adds a pass, copy or
texture, is allowed when it is measured before and after with the real instruments (§1, §6) and
the gain on one side pays for the cost on the other without touching the game or the output.

**Balance, not a one-sided ban.** The machine is playing a game, streaming/recording and drawing
the app's preview at the same time. Spend the side that has headroom in that contended state and
take work off whichever side is starving. In practice on the target machine (Ryzen 3900X, RTX
2070 Super, a GPU-heavy game) the GPU is the scarce side while encoding, so a CPU→GPU move must
show it leaves the game's frame rate and the output's frames alone; a GPU→CPU move must show the
app's CPU use in the contended state stays flat or lower.

**Default trade caps** (starting point; the owner accepts anything larger in the table): in the
app-only states a CPU→GPU move may add at most **2 percentage points** of whole-card utilisation
and **5 W** of board power, its added pass/copy is named in a span with the time in ms/frame, and
its new VRAM is bounded and stated. In the contended state the game's average fps and 1% low, the
output's dropped frames and the app's CPU use must be unchanged within run-to-run noise. Judge GPU
usage by whole-card `nvidia-smi` load and power, the app's `gpu busy` spans, VRAM and frame time;
never by the Windows per-process GPU graph (§6), whose scheduled-time number this rule was
originally written around.

This applies to every task in:

- [`PIPELINE-REBUILD-BRIEF.md`](archive/PIPELINE-REBUILD-BRIEF.md) (P0–P3)
- [`BEYOND-OBS.md`](archive/BEYOND-OBS.md) (B1–B12)
- [`STARTUP-UI-BUDGET.md`](archive/STARTUP-UI-BUDGET.md) (S1–S12, U1–U14)

---

## 1. What "GPU usage" means here

Measure real cost on the same adapter, with whole-family accounting (app plus any helper
processes and their children — ffmpeg, browser/CEF):

- Whole-card `nvidia-smi` load, power draw and clocks — the gate (§6, §6.2).
- The app's own `gpu busy` named pass spans (`ui`, `compose`, `copy`, `readback`, `nv12`,
  `preview`, `feed`, `other`; §7), plus dedicated counters for any new pass, copy or readback.
- Dedicated VRAM and total process GPU memory, including a new helper's ring/atlas.
- Frame time and missed frames, so a "cheaper" change is not just slower elsewhere.
- For a CPU→GPU move, the measured CPU saving (ms/s or cores, app + helpers) — the other half of
  the trade.

Windows' per-process `GPU Engine(*)\Utilization Percentage` (Task Manager's graph) is scheduled
time, not load (§6, §6.1): 52.6 % mean while `nvidia-smi` read 2–4 %, ~5× unstable and seen above
100 %. It may be recorded as supporting "the engine was occupied" evidence only and is never the
gate. GPUView/PIX or a new named span gives per-pass attribution.

Record four states:

1. **Idle**, preview off, empty scene, 60 s.
2. **Idle**, preview on, empty scene, 60 s.
3. **Active**, typical scene (capture + overlay + filters), 60 s.
4. **Encoding**, the state the user cares about (stream/record).
5. **Contended**, the state the balance is for: a GPU-heavy game + stream/record + typical scene,
   60 s. Record the game's average fps and 1% low (or frame-time p99), the output's dropped
   frames, whole-card load/power, the app's CPU and `gpu busy`, and the game's own GPU/CPU use.
   If the test box cannot run the game, mark the row unmeasured and say so; a trade larger than
   the default caps must be measured on the target 3900X + 2070 Super contended before it becomes
   a default.

Warm and cold launch separately for startup tasks.

---

## 2. Classification of the current tasks

### Allowed — GPU-lowering or GPU-neutral

These either remove GPU work or touch only CPU/disk/lifetime:

| Task | Why it is safe |
|---|---|
| S1 GPU preview **implemented + default (2026-12-07)** | The compositor draws on the window's device and the preview samples it. Measured A/B, per-process GPU, 4 Hz sampling, 20 s idle + 20 s dwell-hover: read-back path **19.29 % idle / 21.09 % hover (+1.80 pp)**; shared device **5.49 % / 5.21 % (-0.28 pp)**; default run (no env override) **7.83 % / 7.44 % (-0.39 pp)**. Peak drops 27.58 % to 7.92 %. The CPU read-back stays as the automatic fallback when the device cannot be shared. |
| S1 GPU preview default on DX12 | Removes the preview readback and the egui texture upload; the preview pass itself already exists. Verify with §3's real instruments. |
| S2 lazy blend pipelines | Compiles fewer PSOs at startup; runtime draws unchanged. |
| S3 pipeline cache | Removes repeated shader/PSO compilation; runtime unchanged. |
| S4 lazy readback buffers | Removes unused VRAM allocation; no extra passes. |
| S5 defer NVENC probe | Removes driver/encoder init on launches that never encode. |
| S6 defer plugin DLL load | CPU/disk only. |
| S7 defer monitor/GoXLR enumeration | CPU only. |
| S8 move `ffmpeg::locate` into the probe thread | CPU only. |
| S9 defer Link discovery / sysmon | Removes socket and GPU-counter sampling at launch. |
| S10 fonts / S11 JSON | CPU/disk and one-time atlas; no new passes. |
| S12 Qt start ordering | CPU ordering; the engine start does not gain GPU work. |
| U1 conditional idle tick | Fewer full-window repaints → lower 3D usage. |
| U2–U4 cache stats/mixer/status | Fewer allocations and usually fewer draw calls; no new pass. |
| U5 bake the glass backdrop | One textured quad instead of several full-window translucent meshes → lower fill/overdraw. |
| U8 round font sizes | Fewer atlas entries/uploads. |
| U9–U12 preview/projector/studio/visibility | Remove readbacks, conversions and hidden draws. |
| U13 performance style | Removes shadows/glass overdraw. |
| U14 Qt preview mask removal (**implemented 2026-12-07, pending the per-phase `gpu-probe` number**) | Removes the preview's offscreen layer + mask pass: `TextureItem` draws straight into the window and four anti-aliased corner slivers (`Shape`, fill `previewArea.color`/`Theme.bg`, radius `Theme.radiusControl`) replace the mask. Measured saving owed. |
| P0-1 encoder sharing | Removes an encoder session and its copies. |
| P0-2 one canvas copy | Removes copies. |
| P0-4 GPU media frames | Keeps the decoder texture; removes a GPU→CPU readback and a re-upload. |
| P0-5 browser JPEG/dirty rects | Removes CPU decode/upload work; no new GPU pass. |
| P0-6 compose at output resolution | Fewer pixels/fragment work. |
| P1-1 scale+convert fusion | Removes an intermediate RGBA pass. |
| Q1 output scaler: **Area filter beyond 2:1 — implemented, default, owner-measured 2026-12-08** (needs-proof → **proven**) | The same two NV12 passes; the only change is the fragment's sampling footprint — the exact per-texel box coverage of each output pixel (**9 texture loads at 3:1, 16 at 4:1**, vs **1** bilinear sample). No new pass, no new texture, no new binding. Measured 4K with `nv12_scale_bench`: 3:1 **0.296 → 0.409 ms/frame (+0.113 ms, 0.7 % of a 16.7 ms frame)**; 2:1 **0.480 → 0.465 ms** — the control, because the mode resolves to the tap at ≤2:1 and is bit-identical there. Picture: 4K→720p 1-px line-pair Y stdev **109.5 → 36.5**; text Y PSNR vs an anti-aliased Lanczos-3 reference **20.63 → 30.90 dB**; the aliased tap's encode is **1427 KB vs 951 KB** at the same settings (aliasing costs 50 % more bits). Escape hatch `FERROUS_NV12_SCALE=auto` restores the pre-Q1 tap exactly. |
| P1-2 repeat without copy | Removes NV12 copies. |
| P1-3 filter overhead | Removes redundant clears/allocations; fewer or same passes. |
| P1-4 timestamp gate | Removes GPU query resolve/copy/map when unused. |
| P1-8 Lanczos LUT / separable | Fewer ALU/taps; same or fewer passes (separable adds one pass — measure; prefer the LUT). |
| B1 encoder fabric | One conversion instead of N. |
| B2 held-frame capture | Removes capture copies. |
| B3 damage compositing | Fewer pixels drawn. |
| B4 static-layer atlas | Fewer draws; one cached texture (lower fill). |
| B5 filter fusion | Fewer passes and intermediates. |
| B10 plugin isolation | CPU/process only. |
| B11 latency budget | Instrumentation/queue policy; no new pass. |
| Encoder effort / first-run NVENC | Turns look-ahead, multipass and B-frames off for NVENC (or the user's explicit choice); measured 12.2 → 10.0 % 3D for a 1080p60 record at the same bitrate. Applied only on a fresh profile when Pre-flight proves NVENC, and never over a saved or seeded choice. |

### Default levers B and D (2026-12-08)

Two defaults changed rather than a pass added. Neither adds GPU work.

| lever | new default | what it saves | what the user gives up |
|---|---|---|---|
| **B - preview rate** (`ui.preview_max_fps`) | **30** (already the measured default since `a98b95d`; asserted now so it cannot drift) | When the preview is the only consumer, the engine composes and publishes it at 30 fps instead of the canvas rate: measured **13.43 % → 9.58 %** focused 3D (`SETTINGS-DEFAULTS.md` §5, `POLISH-LEDGER.md` §1). The canvas/output keeps `video.fps` (60 by default); only the preview's own compose/publish cap moves. `0` still means uncapped (the window's redraw ceiling then applies). | A 30 fps preview of a 60 fps source: motion in the preview is sampled every other frame. At monitor size it is not distinguishable; the program and the recording are untouched. |
| **D - GPU scheduling priority** (`video.gpu_priority`) | **off** (was on) | The app shares the GPU with the game it captures instead of asking the driver to schedule its work ahead of other programs. The priority class only acts under contention, so idle and steady-state GPU numbers do not move; the saving is the game's frame time on the machine that games and encodes at once. **Not measurable on one box** - it needs the 3900X/2070S pair with a GPU-saturating game. | Under a saturated GPU, Ferrous can render late (preview frames dropped, render lag reported) where the high class used to win. The setting remains for a user who would rather have Ferrous frames than the game's; turning it on applies immediately and cannot be lowered until restart, as the hover says. |

The v3 migration moves the old default (`gpu_priority: true`) to off once per profile and reports it;
a profile already at v3 keeps an explicit on. See `SETTINGS-DEFAULTS.md` §6.

### Needs proof — measured trade, accepted when the numbers justify it

Under the 2026-12-28 revision, a task here is accepted when it passes §3's criteria, not only when
every engine reads flat: a measured GPU rise is allowed when it is named, bounded, outweighed by a
measured CPU, latency or frame-rate gain, and recorded with a fallback or off switch. A task does
not ship until its table is recorded.

| Task | Risk |
|---|---|
| S1 GPU preview (again) | Device sharing can change queue behaviour; measure 3D/Copy/VideoProcessing and VRAM. |
| U6 9-slice card chrome | Adds a texture; reduces shape draws. Measure fill and texture binds; keep the vector path if GPU rises. |
| U7 icon mesh cache | CPU-only if it caches meshes. A texture atlas adds uploads and needs a §3 table showing it is cheaper. |
| P0-3 async NVENC | May raise `VideoEncode` utilisation at the same fps. Prefer pool/lookahead sizing (neutral); async needs a table showing its latency/CPU gain pays for the cost. |
| P1-8 separable Lanczos | Adds an intermediate pass. Prefer the LUT version; separable needs a §3 table. |
| B6 browser shared texture — **measured 2026-12-28, RTX 4070 Ti SUPER; contended and multi-source cost still unmeasured** | Clean 60 s A/B after 10 s settle, transparent animated 802×452 browser overlay, 1920×1080 canvas, NVENC recording. Both paths held 60 fps with missed 0; GPU runs had `webview host:` and no `browser:`, CDP the reverse. **Active CDP → WebView2:** whole-card util 6.0 → 6.8 %, power 64.6 → 65.4 W, VRAM 1063 → 1072 MiB; system CPU 4.4 → 3.8 %, app CPU 20.2 → 22.5 s, browser CPU 26.6 → 7.3 s per 62 s window; work avg 0.19 → 0.13 ms. **Recording CDP → WebView2:** util 11.1 → 10.0 %, power 67.8 → 67.6 W, VRAM 1214 → 1224 MiB; system CPU 5.1 → 3.9 %, app CPU 31.1 → 31.0 s, browser CPU 27.1 → 7.4 s; work avg 0.35 → 0.23 ms. GPU busy 3.16 → 3.26 ms/s; both recorded with **zero BGRA readbacks**. The earlier libx264 B6 runs incurred 37–39 ms/s of readback and are a software-encoder comparison, not the NVENC result. The benchmark now identifies CDP Edge processes by their unique profile path after Edge relaunches. **Four-source active check** (four 802×452 animated browser sources, 30 s sample): CDP → WebView2 system CPU 8.6 → 4.7 %, app CPU 18.5 → 14.1 s and browser CPU 47.1 → 10.6 s per 31 s window; whole-card util 13.1 → 12.1 %, power 66.4 → 67.2 W, VRAM 1182 → 1204 MiB; work avg 0.27 → 0.13 ms. All four WebView2 hosts reported ~60 frames/s with dropped 0 and failed 0; both modes held engine 60 fps with missed 0. GPU host remains off by default with automatic CDP fallback. Contended gaming and imported OBS scenes are still unmeasured. |
| B7 GPU media | If hardware decode is already on, removing the readback is a win. If it switches software decode to hardware, it raises `VideoDecode`; gate per source and keep software as an option. |
| B12 auto-tune | Runs a short encode benchmark. User-triggered only; never on idle launch. |
| Vertical shared preview ring | The vertical canvas is already composed whenever a vertical output or transition needs it; the ring adds a publish of that picture only while the Vertical dock is visible (30 fps, no CPU read-back), and the compose is gated to the ring's due frames when the preview is its only consumer. Measured with `tools/vertical-cost.ps1` (1080p60, 1080x1920 vertical canvas, RTX 4070 Ti SUPER; the script was removed with the Qt shell on 2026-12-09, so this is a historical record): static scene **8.8 % V-visible vs 8.8 % V-closed**; animated test pattern **17.9 % vs 9.4 %** (per-run counter noise ~±2 pp; the engine's own number is the stable one: vertical compose **0.76 ms/frame** at 30 fps, 1.51 ms before the gate); dock hidden **0.0 %**. |
| P2-3 10-bit/HDR output | More bandwidth and encoder work. Out of scope until the user chooses it explicitly. |
| L3 scaled / 4:4:4 Program JPEG Link — **proven 2026-12-08 (passes +2 on `heavy`, accepted)** | Before: a Program JPEG link at a size other than the canvas, or any 4:4:4 link, lost the zero-copy YCbCr path — the compositor copied the whole canvas back as BGRA (**8.29 MB/frame at 1080p**) and every worker ran a float-per-pixel BGRA box scale plus the JPEG colour conversion. After: the compositor's **existing** NV12 pass writes the link's size (`set_nv12_size`) and chroma layout (`set_nv12_chroma`, 4:2:0 or 4:4:4) and the sender encodes that JFIF directly — **no new pass, no new texture**; the two 720p NV12 draws (luma + chroma, `nv12PassesPerFrame` 0 → **2.00**) replace the read-back and the CPU scale. Measured 1080p→720p, q85, 60 fps, 10 s, one real loopback receiver: sender CPU **21.52 s → 2.83 s per 10 s** (**35.9 → 4.7 ms/frame, ≈2.15 → ≈0.28 cores**); `render_bench 8 gpu heavy` process CPU back-to-back **21.5/18.3 s → 5.9/5.4 s (−70 %)**, `bgra readbacks` **1.00 → 0.00**, compose GPU flat at 0.02 ms, link bitrate flat (47.98 vs 48.70 Mbps). Picture vs the CPU path, decoded and compared with a Lanczos-3 reduce: **+0.49 dB / +0.0049 SSIM at 4:2:0, +3.57 dB / +0.0051 SSIM at 4:4:4**. The non-regression gate's one regression (NV12 passes 2.00 vs a 0.00 baseline) is recorded as an **accepted, capped trade** in `tools/pipeline-budget-baseline.json` (max 2/frame, reason "L3", this section), not as a baseline edit — see `docs/PIPELINE-BUDGET.md`. `pipeline-budget:accepts heavy/nv12PassesPerFrame` |

### Out of scope unless measured and accepted — no blanket ban

Under the 2026-12-28 revision these are not banned for using the GPU; they are banned from
shipping **unmeasured**. A row here moves to the table above once it has a §3 before/after table
showing the trade pays.

| Task | Why as written |
|---|---|
| P1-5 nested scenes on the GPU | Moves CPU composition to the GPU. Measure CPU compose saved against the GPU cost; keep the CPU path for small nested scenes where it does not pay. |
| P1-7 GPU transitions | **Implemented 2026-12-07; owner reclassification pending — not approved.** The 2026-12-03 reason ("keep CPU transitions") predates the measurement. Counters on the integrated tree: compose passes **3.00/frame vs 2.00**, read-backs **1.00/frame vs 2.00–3.00**, CPU frame writes and uploads **0 vs 1** (`wip/ui-parity/TRANSITIONS-GPU.md` §5, `FINISH-QUEUE.md` L6). `pipeline-budget` is flat because no budgeted scene uses a transition. The missing piece is the four-state `gpu-probe`/`gpu busy`/whole-card demonstration; it is a normal needs-proof measurement now. |
| B8 content-aware encoder control | Adds a per-frame GPU complexity probe. Needs proof if it lowers total load or encoder work; off by default and never automatic until measured. |
| B9 multi-adapter orchestration | Uses a second GPU. Can be a user-selectable mode when it is off by default and both adapters are measured; total app GPU usage alone is no longer a ban. |
| U7 icon texture atlas | Adds a texture upload and state changes; CPU mesh caching only unless a measured table shows the atlas is cheaper. |
| Any always-on shader effect, blur, particle layer or per-frame full-window pass | Ban stands for **always-on** and automatic: a user-selectable mode must default off, explain the cost, and pass §3 if it is to be a default. |

If a rejected item is still wanted as a *user-selectable* mode, it must default off, explain the
cost, and never turn on automatically.

---

## 3. How to prove a change

1. Pick the four states in §1.
2. Run the same scene and settings on the current build and the change.
3. Capture 60 s after a 10 s settle. Record whole-card `nvidia-smi` load/power/clocks, the app's
   `gpu busy` spans plus any new counters, VRAM, frame time and missed frames, and — for a
   CPU→GPU move — the measured CPU saving across app + helper processes.
4. Compare warm and cold launch for S-tasks.
5. Decide with the real numbers:
   - **Idle stays idle:** the two idle states stay flat; a feature that is unused costs nothing.
   - **No harm:** frame time and missed frames do not get worse at the same fps and scene.
   - **Bounded, named cost:** whole-card load, power and VRAM stay flat or lower — or, within the
     default trade caps above (2 pp, 5 W, bounded VRAM), the rise is named by pass span with its
     ms/frame and outweighed by the measured CPU/latency gain. A larger trade is accepted by the
     owner in the table below, with its fallback/off switch.
   - **Contended stays whole:** with the game running, its average fps and 1% low and the output's
     dropped frames do not get worse, and the card is not pushed from "busy" into "saturated".
     On the target machine the GPU is the scarce side; on a CPU-starved scene the CPU is.
   - **The other side is measured too:** a GPU→CPU move shows the app's contended CPU use flat or
     lower, not just the GPU saving.
   - **No unexplained cost:** `other` rising or a scheduled-time counter is not proof.
   If the trade does not pay, redesign or revert.
6. Put the before/after table in the PR and in the task's Result line; record accepted trades in
   §2 / the table below.

For projector work (N projectors, the multiview grid), the repeatable harness is
`pwsh -File tools/pipeline-budget.ps1 -Projectors`; see
[`MEASURE-PROJECTORS.md`](archive/MEASURE-PROJECTORS.md) for the rows, the numbers and the stop condition. A
projector is a new consumer of pictures, so it is **needs proof**: the configured-but-unheld row
(`projector-idle`) must stay flat against `light`, and any open projector's added cost is a product
decision recorded with the table below.

For startup tasks, also record:

- window visible, first frame, engine started, first preview;
- PSO count and compile time (S2/S3);
- second-device existence (S1);
- readback count per preview frame (S1/U9).

For UI tasks, use `log_ui_rate`, `FERROUS_PERF_LOG`, and a 60 s idle capture with the window
focused and unfocused.

For the vertical preview, the historical measurement (`tools/vertical-cost.ps1`, removed with the Qt
shell on 2026-12-09) compared three states (V visible / V closed / both closed) on a controlled
scene and printed the engine's own vertical-compose time and the dock's publication rate. The
numbers above are that record; a new measurement needs a shell that can show the panel.

---

## 4. Default posture

When in doubt, prefer the change that removes work or copies, then the side with headroom in the
contended state (gaming + streaming/recording). A GPU move is not forbidden — bring the §3 table
and the measured trade. A change that makes either side busier with no measured gain on the other
is not an optimisation; at idle the app stays idle.

---

## 5. Measured: the Qt window presents twice per painted frame (2026-12-05)

The 240 Hz panel exposed a UI cost unrelated to the engine. With a live preview the Qt window paints
**~62-63 QML frames/s** (`updatePaintNode` counted for 16 s) but reports **~125-130 presents/s**
(`QQuickWindow::frameSwapped`, and the app's fps readout). A minimal Qt Quick window on the same box
reports exactly one swap per frame (240/240), so the extra frame is ours.

The strongest candidate, from the code and the timing: `TextureNode` re-binds its texture
(`QSGSimpleTextureNode::setTexture` in `acquireForRender`) inside `beforeRendering`, after the
scene-graph sync. That call marks the node dirty and schedules a second, same-content frame for the
next vsync. It is one extra full-window QML composite per preview frame; the engine's own compose is
unaffected.

Experiment (same build, temporary C++ present counter, 9 s static desktop each): **both `setTexture`
calls disabled → 65-68 presents/s**; restored → 126-129/s. A same-pointer guard (`if (texture() !=
next)`) changes nothing because the engine's 3-slot ring hands a different wrapper every frame.
That pins the second frame on the post-sync bind, not on the timer or the render loop.

Landed with this note (both remove work, neither adds a pass):

- **One shared 16 ms preview driver** (`textureitem.cpp`) instead of every preview item calling
  `update()`/`window->update()` from its own timer, which let several items request several frames
  per period (the 155 fps reading the operator first saw).
- **The diagnostic `mappingText` no longer embeds the per-frame serial** and refreshes at 1 Hz; it
  used to change 60 times a second, so the QML Text was relaid out every frame.

Still open (needs a QSG change, not a timer): rebind the slot texture during sync/draw rather than
`beforeRendering`, or wrap the shared texture in one `QSGDynamicTexture` whose update does not mark
the node dirty. Until then the UI composites each preview frame twice. Measure with `nvidia-smi`
GPU-busy before/after; the app's fps readout counts swaps, not painted frames.

**Resolved 2026-12-07 (C1 + C2, `PREVIEW-CADENCE-ATTEMPT.md` attempt 3).** The bind moved out of the
paint: the pane holds two leases (painting + prefetched) and `setTexture` for the next slot lands in
`afterFrameEnd`, before the next sync, so it no longer schedules a second composite. The driver also
paints at the ring's measured rate instead of 60 Hz. Measured `--bench` at a 30 fps ring: window
**95–98 → 35–37 fps** with the default composition, `asks 31–32 = paints 31–32` vs 29–31 ring
frames/s, presents per paint **2.0 → 1.16**, no stall or keyed-mutex timeout (one cold-start
`AcquireSync` before the first shared frame). With the mixer dock hidden the window tracks the ring
1:1 (26–35 vs 27–31), so the leftover frames are other UI repaints, not the preview. The `nvidia-smi`
GPU-busy delta this section asked for is still owed; the swap count is the app-side evidence.

**App-level GPU measurement (2026-12-07, per-process counters).** The interactive
`tools/gpu-probe.ps1 -Launch` cannot be driven headlessly (it waits for I/H/D/C/O keystrokes and
defaults to the egui app), and whole-GPU `nvidia-smi` is useless on this box because another
process keeps the GPU at ~99 %. The measurement that works is Windows' per-process
`\GPU Engine(*)\Utilization Percentage`, filtered to the shell's PID: 18 s settle, then 12 samples
at ~1 Hz, same content each run. Qt shell at rest with the Preview dock **shown** (1280x720 ring,
30 fps): mean **3.9 %**, median **2.8 %**, one 17.7 % outlier (start-up re-render). With the Preview
dock **hidden**: **0.0 %** on all twelve samples. That is the "idle Qt UI at 0 GPU" claim backed by a
number, and it is the instrument to use for the before/after still owed on U14 and studio A1/B4
(rebuild the pre-change tree and run the same two states). Memory on the same runs: ~10.3-11.1 GB
device-wide, not app-attributable.

---

## 6. Task Manager's GPU graph is scheduled time, not utilisation (2026-12-08)

Three instruments read the same 300 s on the same box, while the owner used the app:

| instrument | what it measures | reading |
|---|---|---|
| Windows `\GPU Engine(*)\Utilization Percentage`, this process (Task Manager's GPU graph) | the fraction of each window an engine had a context **scheduled** | **25-43 %**, peak **86 %**, 300 s mean **52.6 %** |
| `nvidia-smi --query-gpu=utilization.gpu` | the whole GPU busy, from the driver | **2-4 %** |
| the app's `gpu busy` (`GPU compositing` in the Stats dock, `FERROUS_PERF_LOG`) | time the app's instrumented GPU passes actually ran | **0.3-0.8 %** (4.4 ms/s) |

The first row is not a second opinion on the same quantity. The PDH "GPU Engine" counter reports how
much of each sampling window an engine had a context *scheduled*. A compositor presenting a large
window keeps its 3D context scheduled while it waits for present/vsync and queue time, so the process
reads 10-30x high: a 52.6 % average against 4.4 ms/s of instrumented pass time is not a
contradiction, it is the counter doing exactly what it says.

**How to measure the real number:**

```powershell
nvidia-smi --query-gpu=utilization.gpu --format=csv -l 1
```

and the app's own figure: `GPU compositing` in the Stats dock, or `gpu busy` in the perf log with
`FERROUS_PERF_LOG=1`. The Stats dock now draws both side by side: the `GPU` row first (the driver's
whole-GPU figure, the same number nvidia-smi reports) and `GPU (OS engine)` second (this process's
Windows engine counter, labelled *scheduling time, not utilisation*). A missing counter reads
`unknown`, never 0.

**Rule: judge this app by `gpu busy` and nvidia-smi, never by Task Manager's GPU graph.** The graph
is still useful for "is another process using the card", but its per-process percentage is scheduled
time: it cannot gate this budget (§1) and it must not be quoted as the app's utilisation.

**Update 2026-12-25: the present fix makes the graph read lower, and the instrument rule is unchanged.**
`crates/ferrous-nvenc/src/settle.rs` now puts a 16×16 present into an unattached swap chain after the
app's GPU work, ordered after it on the card. With hardware GPU scheduling Windows had kept counting
the process as busy after its work was done; drawing 60 times a second read 34 % before, 0.5 % with
the tiny present after (`settle.rs:1-19`; `FERROUS_GPU_SETTLE=0` turns it off, and the present is
for the counter only). The number is now closer to the card's own load, but the counter still
measures scheduled time and this rule does not change: gate by `gpu busy` spans, `nvidia-smi`
(whole-card load, power draw), VRAM, frame time and missed frames — not the graph.

### 6.1 Calibrated, not inferred (2026-12-09)

The "10-30x" above was an inference from one session. It has now been measured directly, by sampling
the OS counter and `nvidia-smi` in the same window against a process whose real cost is known:

| window | OS `engtype_3d` for the process | `nvidia-smi` whole GPU | ratio |
|---|---|---|---|
| `render_bench` (continuous offscreen composition) | 68.24 % mean, **129.03 % max** | 14 % | **4.87x** |
| `render_bench`, second run | 99.76 % | 0 % | not a ratio at all |
| desktop idle, no GPU process | 0.00 % (all instances, `dwm` included) | 2 % | — |

Two things follow that the earlier text did not say:

1. **The inflation factor is ~5x here, not 10-30x**, and it is not stable — the same binary produced
   68 % and 99.76 % in consecutive runs while the driver read 14 % and 0 %.
2. **A single instance can exceed 100 %** (a 3D instance was seen at 164.12 %). A percentage above
   100 is not a share of anything; it is a count of scheduled windows, and once that is understood the
   counter's whole scale is uninterpretable as utilisation.

The counter still earns its place in the Stats dock, because *scheduled time is the thing that
competes with a game* — but it must be read as "the engine was occupied", never as "the app did this
much work", and never converted into a percentage of the card.

**To reproduce**: `tools/gpu-engine-sample.ps1` records both instruments side by side with the ratio
and the count of instances above 100 %:

```powershell
pwsh -File tools/gpu-engine-sample.ps1 -Label preview-open   -Seconds 30
pwsh -File tools/gpu-engine-sample.ps1 -Label preview-hidden -Seconds 30
```

`nvidia-smi pmon -c N -s u` gives a driver-side per-process SM figure that does not have the
scheduling artefact, but it prints `-` when a process did no work in the sample window, so it is only
useful while the thing under test is actually running.


### 6.2 Four states on the owner's machine: the counter is not the app (2026-12-09)

> **Do not chase the per-process GPU percentage.** Ten hours were spent on it. Judge the app by
> whole-card load (`nvidia-smi`) and power draw. The per-process figure is scheduled time (§6, §6.1).

Measured with `gpu-probe.ps1` (30 s per state, per-process `\GPU Engine(*)\Utilization Percentage`
summed by engine type, then one `nvidia-smi` reading right after). RTX 4070 Ti SUPER, 2560x1440 @ 60,
`hevc_nvenc`, HDR display (captures tone-mapped), Ferrous 1.1.6 (egui build).

| state | per-process 3D counter | whole card (`nvidia-smi`) | encoder (`nvidia-smi`) | power |
|---|---|---|---|---|
| app open, idle, no game | `ferrous` **66.5 %** mean, 75.7 max | **4 %** | 0 % | 47 W |
| window minimised | `ferrous` **76.1 %** mean, **118.1 max** | **0 %** | 0 % | 47 W |
| recording, no game | `ffmpeg` **93.1 %** (max 110.8), `ferrous` 0.8 % | **3 %** | 14 % | 49 W |
| recording + game (CoD) | `cod` 32.7, `ffmpeg` 24.6, `ferrous` 5.1 | **97 %** | 12 % | 199 W |

What it shows:

1. **The counter is not load.** With nothing but Ferrous open the card is at 0-4 % and 47 W while the
   counter reads 66-76 %. A reading of 118 % is a count of scheduled windows, not a share.
2. **The prediction in `HUNT-PRESENT.md` §8 item 1 is falsified.** Minimising did *not* bring the
   counter to ~0 (it rose to 76 %), so the flip-queue/present explanation is not the cause, and
   lowering `desired_maximum_frame_latency` or the preview rate should not be expected to move it.
3. **The counter moves between processes.** Once recording starts, the large figure is on the
   `ffmpeg.exe` child (93 %) and Ferrous drops to 0.8 % while the card stays at 3 %. Why it moves
   (frame hand-off waits between the two processes) is **not established**.
4. **Real cost while gaming** is the video encoder, about 12-14 % of the NVENC engine, which is a
   separate unit from the one the game uses. The 97 % is the game. Whether recording costs the game
   any fps was **not measured**; that needs a with/without-recording run and an fps reading.

Reproduce: `tools/gpu-engine-sample.ps1` (§6.1), or the owner's `gpu-probe.ps1` + `run-gpu-test.bat`.

---

## 7. The instrument: every term of a frame is now named (2026-12-09)

The `other 36.22` bucket in the `encode-mixed` line was 97.6 % of all measured GPU time and had never
been split: `other = compose total - the named passes`, and the doc described it as "the copies and
restore passes between them, and the encoder feed" without ever measuring which. That is the hole the
3D-usage question kept falling into, so it is closed with timestamp marks rather than estimates.

The marks are `SEG_TS_INDEX` in `crates/ferrous-render/src/gpu.rs`: five writes on the command
encoder, resolved and copied with the existing pair, and read back as spans.

**`gpu busy` now reads:**

```
| gpu busy 4.12 ms/s (ui 1.06, compose 0.45, encode 0.14, copy 0.21, readback 0.03,
  nv12 0.14, preview 0.30, feed 0.08, other 0.00), ts pairs 45 (ui 15)
```

| term | what it times |
|---|---|
| `ui` | the shell's own egui pass, reported back by `report_ui_gpu` |
| `compose` | the named compose passes (`main canvas` + `vertical canvas`) |
| `encode` | the NV12 conversion passes |
| `copy` | the shared-canvas copy **and its restore pass** |
| `readback` | the BGRA read-back copy to the CPU |
| `nv12` | the NV12 conversion, measured as a span so it can be checked against `encode` |
| `preview` | the preview pass — the one that runs when a preview is on screen |
| `feed` | `feed_encoders`: handing the composed picture to the encoder ring |
| `other` | whatever no mark covers. **This is the number that must stay near zero** |

`other` is now the residual *after* subtracting the spans, so a non-zero `other` is a real finding
(unmarked work in the submission) rather than a shrug.

**The shell's side of the frame is split too.** The 5 s line now reads:

```
UI redraws: 15.4/s; frame 66.5 ms (ui 1.9 ms, outside 64.6 ms); window 1278x1360 points at 1.00x
```

`ui` is the time inside the shell's `ui()` pass. `outside` is everything else in the interval —
eframe's tessellation and egui render, the submit, the present, the DXGI frame-latency wait, and any
deliberate pacing sleep. **`outside` is where a present-bound frame shows up**, and it is the number
that could never be seen from a pass timestamp.

### Reading it

1. `gpu busy` near `ui + compose` and `other` near 0 → the passes are the cost, optimise passes.
2. `gpu busy` small but `outside` large → the frame is bound outside our work: present, vsync/VRR, or
   pacing. No pass optimisation can move it.
3. `other` large → unmarked work in the submission; that is a bug in the instrument, and it is now
   visible instead of hidden.

### What is still not measurable from inside

DWM's own composition of the window, and the display's scanout. `outside` bounds them together with
eframe's render and the present; separating those three would need a DXGI present-duration query or an
ETW/GPUView trace, which is the next step if `outside` turns out to be the whole story.
