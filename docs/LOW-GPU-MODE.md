# Low GPU / Streaming mode

> **Ported from `main` (`bc27889`), 2026-12-09.** Still a design: there is no Low GPU mode in this
> tree. `VideoSettings` (`crates/ferrous-core/src/settings.rs`) has `gpu_preview`,
> `preview_max_fps`, `preview_slow_when_inactive` and `gpu_priority`, not a mode selector; the mode
> itself - its settings, caps, adaptive controller and budget readout - does not exist. The only
> slice of PR 2 that landed is the encoder half:
> `EncoderEffort` (Auto/Quality/Balanced) and the first-run NVENC `p3`/no-B-frames/Balanced profile
> (measured 12.2 -> 10.0 % 3D at 1080p60). Its §2 and §6 budget tables rest on the older
> synchronous read-back numbers and are superseded by `AUDIT-CPU.md` §6 and `AUDIT-GPU-PASSES.md`
> §1; when the mode is built, `GPU-BUDGET.md` is the binding rule for it.

**Status:** design, not implemented. Branch `perf/gpu-budget`, 2026-12-01.

This document specifies a "Low GPU / Streaming" mode for Ferrous Studio: a policy that keeps the
game's GPU headroom while streaming or recording **without changing the encoded picture beyond what
the user already chose**. It is based on the measurements in [`OBS-WINS.md`](OBS-WINS.md) and
[`STREAM-PATH.md`](STREAM-PATH.md). There is no `docs/GPU-COST-AUDIT.md` in this tree; the stage
costs below come from those two reports.

The machine behind the numbers is an RTX 4070 Ti SUPER (16 GB), Windows 11, D3D12, release build.
Where a number is extrapolated it is marked **est.**.

## TL;DR

- **This is a preview/monitor policy, not an encoder mode.** With the mode on, the stream and the
  recording keep their resolution, frame rate, bitrate, codec and (unless the user explicitly applies
  the suggested preset) their encoder preset. Only what Ferrous draws *on screen* is capped.
- **Two PRs.** PR 1 is safe: settings, a pure budget model, preview/multiview/projector caps, hidden
  source pause, and a budget readout. PR 2 is explicit output work: the measured `qres` live default,
  a one-click low-load encoder preset with a diff, and expensive-source/filter/transition warnings.
- **At 1440p60, Low costs about 1.7 ms of 3D/compute (10% of a 16.7 ms frame) plus ~7% NVENC ASIC.**
  Balanced is ~1.9 ms (11%) plus ~16%; Quality is ~2.6 ms (16%) plus ~17%. The encoder ASIC is not
  the constraint at 1080p/1440p60; the copies, readbacks and CPU composites are.
- **Never automatic:** encoder bitrate, rate control, preset, tuning, multipass, B-frames, output
  resolution, canvas resolution/frame rate, HDR tone-mapping, browser size, or any filter that
  affects output.
- **4K144 cannot be made comfortable on this card.** Low mode still spends ~48% of the 6.94 ms frame
  and the encoder runs at ~1.2× real time. Show that honestly instead of hiding it.

## 1. Goal, success criteria and non-goals

### 1.1 Goal

When a game and Ferrous share one GPU, Ferrous should consume as little of the game's frame budget as
possible while producing exactly the output the user configured. The mode should:

1. Remove work that only exists to show Ferrous's own UI (preview, multiview, projectors).
2. Avoid work that exists only because something *could* need CPU pixels (readbacks, CPU blends,
   CPU nested scenes) when nothing actually does.
3. Keep the encoder on the zero-copy path where the hardware allows it.
4. Tell the user when a source, filter, transition or canvas size is the thing costing frames, and
   offer a cheaper alternative — without changing it silently.

"Low GPU" in this document means **low 3D/compute contention with the game**, not low bitrate. The
NVENC ASIC sits beside the 3D pipeline and is rarely the gamer's problem at 60 fps (measured `enc%`
37–50% while encoding 4–10× faster than real time).

### 1.2 Success criteria

- The output stream/recording has the **same resolution, frame rate, codec, bitrate, rate control,
  keyframe interval, B-frame count and preset** as before the mode was enabled.
- No output frame is dropped or delayed because of the mode. Encoder latency is unchanged.
- The mode is applied without stopping the stream or recording (preview/monitor settings are not in
  `VideoSettings`, so they do not restart the render thread).
- With the preview dock hidden, an idle Ferrous (no output, no studio mode) costs near zero 3D work.
- The Stats dock can explain where the frame budget went in GPU milliseconds, and the mode can say
  "this is preview work" vs "this is a nested scene / transition / encoder problem".

### 1.3 Non-goals

- Making a 4K144 stream fit on this GPU. It does not; see §6.
- Improving compression efficiency, lowering bitrate, or changing quality metrics.
- HDR output. The encode path is 8-bit NV12; HDR displays are tone-mapped to SDR at capture.
- Fixing a CPU-bound game, a CPU encoder (x264), or a bad network. Those need different advice.
- Replacing the existing per-source "Limit capture framerate", preview cap, or Stats dock. The mode
  composes with them (it takes the lower of the two).

## 2. Measured ground truth

All figures are **per frame** unless stated. Read the full method and caveats in the source reports.

| Stage | 1080p | 1440p | 4K | Source / note |
|---|---:|---:|---:|---|
| Canvas compose, GPU draw only, 10 layers | 0.10 est. | **0.168** | 0.38 est. | `OBS-WINS` frame-level table; 4K by pixel ratio |
| Canvas compose + BGRA read-back | 1.7 est. | **1.834** | 5.6 est. | measured path is pipelined, so not the sum of the two rows |
| BGRA read-back alone | **1.58** | **2.33** | 5.24 est. | `STREAM-PATH` §4.1; 4K from the 1440p bandwidth |
| NV12 read-back alone | 0.6 est. | 0.9 est. | 1.85 est. | 37% of BGRA bytes, `STREAM-PATH` §4.1 |
| NV12 scaled 1440p→1080p, GPU, no read-back | **0.730** | — | — | `OBS-WINS` after-only table |
| NV12 scaled 1440p→720p, GPU, no read-back | **0.555** | — | — | `OBS-WINS` after-only table |
| Aux preview 360×203 (multiview thumb) | — | **0.330** | — | full compose + auxiliary preview, after path |
| Aux preview 800×600 crop (source projector) | — | **0.851** | — | after path; scales with output pixels |
| GPU fade blend, 1440p | — | **1.636** | 3.7 est. | steady state, reused scratch |
| GPU luma wipe, 1440p | — | **2.110** | 4.7 est. | cached map, reused scratch |
| Cold luma apply, 1440p | — | 3.150 | — | pessimistic allocation control |
| Nested scene, full 1440p canvas + parent (CPU) | 9.2 est. | **16.400** | 36.9 est. | harness CPU replay; see caveat below |
| Nested scene, bounded 1280×720 (CPU) | **8.692** | **8.692** | **8.692** | the bounded plan's cost, independent of canvas |
| Test pattern, one `latest_frame()` | 1.0 est. | **1.743** | 3.9 est. | synthetic CPU generation, not a real capture |
| In-process NVENC P5 (throughput latency) | **3.31 ms / 302 fps** | **5.99 ms / 167 fps** | 13.5 ms / 74 fps est. | not GPU time; see §6.3 |
| In-process NVENC P5 + qres | **3.11 ms / 322 fps** | **5.45 ms / 184 fps** | 12.3 ms / 82 fps est. | `STREAM-PATH` §5 |
| In-process NVENC P3 (projected) | 1.50 ms / 665 fps | 2.51 ms / 399 fps | 5.65 ms / 177 fps | derived from the FFmpeg P3/P5 ratio (2.2× / 2.39×) |
| In-process NVENC P7 + full-res multipass | 3.78 ms / 265 fps | 6.99 ms / 143 fps | 15.7 ms / 64 fps est. | recording-shaped |

**Nested scene caveat.** The 16.4/8.7 ms rows are a CPU replay of "compose the nested scene, then draw
the parent". The engine's parent draw is on the GPU, so the engine pays the **nested CPU compose plus
the upload**, not the parent CPU draw. The bounded 720p row (8.7 ms) is the safer estimate for a
single-item picture-in-picture; the full row is an upper bound. Either way it is the largest
single-frame spike measured, and it is CPU work that stalls the render thread.

**Encoder caveat.** The encode "ms/frame" is steady-state throughput latency, not SM occupancy. Do
not add it to the 3D numbers. The ASIC percentage is the useful busy fraction; the throughput
multiple is the useful headroom check.

**What is not measured.** Real game capture upload, WGC/Duplication copy cost, browser source decode
(the browser UI decode is 2.59 ms, not the same path), HDR tone-map cost, audio, the muxer, and the
UI thread. The budget model in §6 labels those as estimates or leaves them to the Performance Monitor.

## 3. Exact mode definition

Four values: **Off**, **Low**, **Balanced**, **Quality**. Off is the default, so existing profiles do
not change. The mode is stored at the top level of `Settings` (not in `VideoSettings`) because
`Engine::apply_settings` restarts the render thread — and refuses changes while live — whenever
`settings.video` differs. A preview policy must apply live.

### 3.1 Runtime caps (preview and monitors only)

| Area | Off (today) | Low | Balanced | Quality | Touches output? |
|---|---|---|---|---|---|
| Program preview rate | user cap / UI rate; 30 when inactive | **30 fps**; 10 when inactive | **60 fps**; 15 when inactive | user setting; 30 when inactive | No |
| Program preview width | dock width, rounded to 64 px | **640 px max** (480 inactive) | **960 px max** (640 inactive) | dock width | No |
| Vertical preview width | dock width ÷ `vertical_preview_detail` | **360 px** | **480 px** | dock width | No |
| Multiview | 10 thumbnails/s, 360 px, all scene sources warmed | **not opened by the mode**; 2/s, 240 px if the user opens it | **5/s**, 300 px | 10/s, 360 px | No |
| Source projector | 30/s at the item's size | **10/s** at the item's size (a window-size cap is a follow-up) | **20/s**, same size | 30/s | No |
| Hidden sources | stopped after **10 s** (`IDLE_GRACE`), `keep_running` wins | **3 s** | **5 s** | 10 s | Indirect: hidden sources already stop, including their audio; only the delay changes |
| Multiview warms offscreen scenes | yes (`link_targets` includes every scene) | **no** | **no** | yes | No, but cold thumbnails can be blank |
| Per-source capture fps | user / automatic | unchanged | unchanged | unchanged | **Yes** — never auto-lowered |

Why the preview caps are modest: the same-device GPU preview is a blit into a texture egui samples
(no read-back), and `preview_rgba(360)` measured only 0.146 ms. Cutting 60→30 fps and 1280→640 px
saves UI-thread upload/draw and a small GPU pass; it is **not** the main lever. The main levers are
"don't read back to the CPU", "don't CPU-compose nested scenes or transitions", and "don't run eight
capture sources for a multiview nobody is looking at". Say so in the UI.

The caps are implemented by `preview_divisor`, which rounds down to a divisor of the canvas rate: a
60 fps cap on a 144 fps canvas yields 48 fps, and a 30 fps cap yields 28.8 fps. That is fine for a
preview, but the UI must show the **effective** rate, not the requested one, or users will report a
bug.

### 3.2 Encoder recipe (output-affecting; explicit, never adaptive)

The recommended live recipe is the one measured in `STREAM-PATH` §9:

> **P5 (P3 when GPU-bound), tune HQ, multipass qres, 2 B-frames, look-ahead off, temporal AQ off,
> spatial AQ on, CBR, 8-bit NV12.**

| Knob | Value | Where it lives today | What has to change |
|---|---|---|---|
| In-process NVENC | on | `VideoSettings.zero_copy_encoding = true` (default) | Nothing. Requires NVIDIA + GPU renderer + empty `custom_args`; warn when silently unavailable. |
| Preset | **P3** (Low), **P5** (Balanced/Quality) | `EncoderSettings.preset` (`"p3"`/`"p5"`) | A settings write, only through the explicit preset action. P3 is 2.2× P5's throughput for 0.03% SSIM / 0.06 dB PSNR at 1080p; 2.4× at 1440p for 0.05% SSIM. |
| Tuning | **HQ** | hard-coded `Tuning::Hq` in `zero_copy_config` | Nothing. `ll`/`ull` measured the same speed and 0.07% lower SSIM. |
| Multipass | **qres** | hard-coded: `Multipass::Off` for live, `Qres` below P6 / `Full` at P6+ for recordings | **Code**: live currently gets `Off`. `qres` measured 293.7 vs 275.7 fps at 1080p and VMAF +0.33; it is a code default, not a user setting. |
| Look-ahead | **off** (live) | hard-coded: live `0`, recording Quality/VBR `20` | Nothing for live. Recordings keep look-ahead only with a CQ target. |
| Adaptive quantisation | **on, strength 8** | hard-coded `aq: true, aq_strength: 8` | Nothing. ASIC work, no measured throughput cost; it is the anti-banding tool on real content. |
| B-frames | **2** | `EncoderSettings.b_frames` | A settings write in the explicit preset. 4 is worse in every measured metric; 0 scores best only on synthetic noise. |
| Pixel format | **8-bit NV12**, BT.709 limited | video processor BGRA→NV12 in `ferrous-nvenc` | Nothing. There is no 10-bit path; do not offer one in this mode. |
| Rate control / bitrate | **unchanged** | user | **Never** change automatically. |
| Keyframe interval | **unchanged** (2 s default) | user | Never change automatically. |
| `custom_args` | empty | user | An explicit warning: non-empty custom args disable the in-process encoder, so the mode cannot keep the zero-copy path. |

**Output delay.** With 2 B-frames and the corrected surface pool the encoder primes to N−1; the
current code reports an output delay of 11 frames at 2 B-frames (5 before the fix). That is latency,
not GPU cost, and it is unchanged by this mode. Do not "fix" it by changing B-frames automatically.

**Live-edit limit.** A preset/tuning change is structural (`reconfigure_plan` → `NeedsReinit`). The
"Apply low-load encoder settings" action therefore applies to the **next** start of the stream or
recording; while an output is live the engine keeps the current session. Say that in the dialog
("takes effect when you next start streaming/recording"), or require the user to stop first. Bitrate,
rate control, AQ and `qres` can reconfigure in place, but the mode never does those automatically.

### 3.3 Capture choice

The capture path decides whether Ferrous copies pixels at all. Prefer, in this order:

| Source | Path | Cost profile | Low-mode advice |
|---|---|---|---|
| Game Capture (WGC) | capture surface → GPU ring, compositor samples it | one GPU copy, no CPU pixels | **Best for games.** Non-injected, anti-cheat safe. |
| Display Capture (WGC) | same | one GPU copy + HDR tone-map on HDR displays | Use when Game Capture cannot see the game. Captures the desktop too. |
| Window Capture (WGC) | same | one GPU copy | Fine for one window. Do not also capture the same monitor. |
| Video Capture Device (MF) | hardware decode to NV12, GPU upload | scales with camera resolution and fps | 1080p30 is cheap; 4K60 is not. Lower the device format, not the canvas. |
| Media (FFmpeg) | subprocess decode, upload | like a 4K capture; hardware decode helps | Do not leave a 4K video looping behind a hidden scene; pause hidden sources. |
| Browser (Edge) | Edge subprocess → PNG screencast → **CPU decode** → upload | CPU-heavy per frame; 1080p60 is a bad idea | Overlays: keep around 1280×720 or less and ≤30 fps. Offer the change; do not force it. |
| OBS plugin | libobs helper process | unknown; profile it | Watch the helper PID in the Performance Monitor. |
| Ferrous Link receiver | network + decode | GPU link frames only when enabled | Hardware codec on the sender; JPEG/lossless cost more CPU. |
| Image / Color / Text | CPU-generated or static | negligible | Free. |

Rules:

- **Never lower the capture fps of a source that is on the program canvas automatically.** Fewer
  unique captured frames change the encoded output (motion stutter), which violates the goal. The
  existing per-source "Limit capture framerate" is a user setting; the mode may *recommend* 30 for a
  chat/map source, but not apply it.
- **Pause hidden sources** after the mode's grace period. This is already the engine's behaviour
  (`IDLE_GRACE`, `keep_running`); the mode only shortens the grace. The existing rule stops a hidden
  source **including its audio**; `keep_running` is the opt-out, and a source on a canvas is never
  stopped. Shortening 10 s to 3 s therefore affects hidden audio too: say that in the per-setting
  explanation, and do not shorten it for a source the user marked keep-running. If this proves too
  surprising, keep the grace at 10 s in Low and win the GPU time from the preview/monitors instead.
- **Do not duplicate a capture.** Display Capture of the monitor plus Window Capture of the game in
  it costs two copies/decodes of the same pixels. Use one, or a Source Clone for a second placement.
- **Browser limits are explicit.** `SourceConfig::Browser { width, height, fps }` is the raster size
  and rate; changing it changes output sharpness/smoothness. The low mode warns when
  `width × height` is much larger than the on-canvas area or `fps > canvas fps`, and offers
  "Shrink to display size" as a one-click change with an output warning. It does **not** add a hard
  cap: the existing UI range (16–3840 × 16–2160, 1–60 fps) stays, and the user keeps control. The
  Low-mode soft target is ≤1280×720 and ≤30 fps for overlays; show the warning above that, not a
  silent change.

### 3.4 Canvas vs output resolution

| Canvas vs output | What it costs | What it changes | Low-mode rule |
|---|---|---|---|
| **Canvas = output** | one composition, one same-size NV12 conversion | — | **Cheapest.** Recommend "Match canvas to output" as an explicit action. |
| Canvas > output (e.g. 1440p → 1080p) | composition at canvas size + scaled NV12 pass (0.730 ms 1440p→1080p, 0.555 ms →720p) + 3.1 MB read-back if FFmpeg | framing/scale is preserved by the GPU scaler; text is supersampled (sharper) | Keep only if the user wants the supersampling or a zoom/crop source. Never downscale automatically. |
| Canvas < output | upscaling; same conversion cost; softer output | output is softer | Do not recommend. |

Key distinction: **composition and copies scale with the canvas; the encoder ASIC scales with the
output.** A 4K canvas feeding a 1080p stream pays 4K compose + a 4K→1080p conversion but only 1080p
encode. The budget table in §6 assumes canvas = output; §6.4 gives the correction.

Changing either resolution restarts the render thread (`settings.video` comparison) and is refused
while recording/streaming. That is correct: it changes the output. The mode must never do it.

### 3.5 HDR

There is no HDR setting. `ferrous-capture/src/hdr.rs` detects an HDR display when a WGC source starts
and tone-maps scRGB to SDR BGRA (`hdr_white`); the compositor and encoder then see ordinary 8-bit
SDR. Consequences:

- Keep tone-mapping **on** in every mode. Turning it off clips everything above SDR white and
  changes the output catastrophically.
- The tone-map is a per-capture GPU pass on HDR displays; its cost is not in the measured tables.
  Budget **0.2–0.5 ms est. at 1440p** and label it as unmeasured.
- HDR detection is read once at source start. Changing it needs a source restart; the mode must not
  toggle it.
- The encode path is 8-bit NV12 (H.264/HEVC/AV1 8-bit). Do not promise HDR output.

### 3.6 Transitions and nested scenes (warnings, not settings)

These are the two measured spikes that can blow a frame budget on their own.

| Feature | Measured / estimated per frame | Share of 60 fps budget | Rule |
|---|---:|---:|---|
| Fade, 1440p (CPU blend + read-back + re-upload while encoding) | 1.636 + 2.33 = **3.97 ms** | 24% | Warn in Low/Balanced at >1080p or >60 fps. |
| Luma, 1440p (cached map) | 2.110 + 2.33 = **4.44 ms** | 27% | Same; suggest Fade or Cut. |
| Luma, cold | 3.150 + 2.33 = **5.48 ms** | 33% | Never on a 144 fps canvas. |
| Stinger / Matte | blend + video decode + extra compose | ≥ fade | Warn harder; matte splits every frame. |
| Nested scene, bounded 720p (CPU) | **8.69 ms** | 52% | Warn on any visible nested scene; suggest moving items into the parent or a Source Clone. |
| Nested scene, full 1440p (CPU) | **16.4 ms** | 98% | Warn as "will miss 60 fps on its own". |

Warnings are advisory. The mode must not change the transition kind, duration, or a nested scene's
contents: they are creative output.

## 4. Why "no reduction in encoded quality"

The mode's default contract is that **the output bitstream is unchanged**. The only output-affecting
things it may do are behind an explicit user action:

1. **"Apply low-load encoder settings"** changes the stream/record preset (P3/P5) and B-frames (2).
   Show a diff before applying: `Stream: P5 → P3, B-frames 4 → 2; bitrate 12000 kbps unchanged;
   rate control CBR unchanged`. This is the user choosing a different quality/speed point, not the
   mode silently degrading it.
2. **"Match canvas to output"** changes framing/rasterisation. Show the same kind of diff and warn
   that text/browser sharpness and item layout may change.
3. **"Shrink browser source"** changes output sharpness. Same rule.

Everything else in the mode is preview-only and therefore invisible to the encoder. The measured
quality deltas for the suggested preset are small and documented: P3 vs P5 is 0.03% SSIM / 0.06 dB at
1080p and 0.05% SSIM at 1440p; `qres` vs off is VMAF +0.33; 4 B-frames is the only clear regression
(−1.25 to −1.5 VMAF) and is already discouraged.

## 5. Adaptive policy

Adaptive means: when Ferrous's own frame work exceeds a share of the frame budget, reduce **only
preview/monitor work** step by step, and recover slowly when there is room.

### 5.1 Signals

Use the existing 1 Hz `EngineStatus` (no new render instrumentation):

- `render_ms` — smoothed whole-frame work on the render thread.
- `max_frame_ms` — worst frame in the last second.
- `gpu_wait_ms` — time blocked on the GPU read-back (the pipelined path's stall indicator).
- `lagged_frames` — cumulative missed deadlines (delta per sample).
- `fps` vs `1000 / budget_ms`.

Optionally use `gpu_ms` (the compositor pass's timestamp) to distinguish "GPU is late" from "CPU work
is late". Do **not** use encoder speed to trigger preview cuts: encoder backpressure does not improve
when the preview is smaller, and cutting the preview would hide the real problem.

### 5.2 Thresholds and steps

```
budget_ms = 1000 / video.fps
over = render_ms > 0.80 * budget
    || max_frame_ms > 1.50 * budget
    || gpu_wait_ms > 0.25 * budget
    || fps < target_fps - 2
    || lagged_delta >= 2
```

- Require **2 consecutive over samples** before stepping down (a scene load is not a trend).
- **Level 0 → 1** after 2 over samples; **1 → 2** after 3 more.
- **Recover 2 → 1** after 30 s with `render_ms < 0.50 * budget` and no misses; **1 → 0** after
  another 30 s. At most one step per 30 s. Recovering is slower than degrading.
- Reset to level 0 when the mode changes or the user pins the level.
- Never turn the preview off; the minimum is 15 fps at 480 px. A black/absent preview reads as a bug.
- If level 2 is still over, stop adapting and surface: *"Low GPU mode has already reduced the
  preview. The remaining cost is outside it: <top source / encoder / transition / nested scene>."*

### 5.3 What may be reduced automatically

| Knob | Level 1 | Level 2 | Why it is safe |
|---|---|---|---|
| Preview fps | half the mode cap (min 15) | 15 | Preview only; no output consumer. |
| Preview width | ×0.75 (min 480) | 480 | Preview only. |
| Vertical preview width | ×0.75 | 360 | Preview only. |
| Multiview rate | half | 1/s | Thumbnails only. |
| Projector rate | half the base | quarter the base (min 2/s) | Projector window only. |
| Hidden/offscreen sources | shorter grace | stop | Already the engine's policy; never touches a source on the program canvas. |

### 5.4 What must never be reduced automatically

- Encoder bitrate, rate control, preset, tuning, multipass, look-ahead, AQ, B-frames, codec, GOP.
- Output resolution, output frame rate.
- Canvas resolution, canvas frame rate, vertical canvas.
- HDR tone-mapping and colour range.
- Capture resolution/format, browser raster size, media decode settings.
- Any enabled filter that affects output (colour, chroma key, LUT, background removal, plugin).
- Transition kind/duration, scene item visibility/transform/opacity, audio levels/routing. A hidden
  source's own audio still follows the existing pause rule (§3.1), not an adaptive change to audio.
- Link codec/quality/size, recording container/path.

The reason is not only quality: a preset/tuning/size/GOP change is a structural NVENC change
(`ReconfigurePlan::NeedsReinit`), so it cannot be applied live. The engine logs `NeedsReinit` and
leaves the old session running; a "clever" auto-change would either do nothing or force a reconnect,
split a shared encoder hub into two sessions, and change recording keyframes. None of that is a
preview optimization.

### 5.5 Where the controller lives

App-side, in `app/src/low_gpu.rs`, driven once per second from `Engine::status()`:

- It already owns `sync_preview_config` (the preview config is app state, not engine state).
- It can call `Engine::set_monitor_rates` / `set_offscreen_warm` / `set_source_idle_grace` without
  touching the render loop's structure.
- It can keep the hysteresis state in `App` and show it in the UI.
- The pure state machine (`AdaptiveState::observe(sample) -> Level`) is unit-testable without a GPU.

An engine-side controller would need a new thread or render-loop logic and would still have to be
driven by the same status; there is no benefit for this scope.

## 6. GPU budget model

### 6.1 Assumptions (state them in the UI)

- GPU renderer, one main canvas, canvas = output, no vertical canvas, no HDR display.
- One live output on in-process NVENC; no recording, replay, virtual camera, Link, studio mode.
- 10 visible layers, no transitions, no nested scene, no CPU-forcing filter.
- 3D numbers are **per rendered frame**, from the measured stage costs above. They exclude the game,
  the desktop compositor, audio and the UI thread.
- 4K is extrapolated from 1440p by pixel count (×2.25); encoder capacity is extrapolated by the same
  ratio. 4K NVENC may be worse in practice because of memory bandwidth; treat it as optimistic.
- ASIC % = measured `enc%` at the measured throughput, scaled to the target fps:
  `asic% ≈ enc_at_capacity × target_fps / capacity_fps`. It is a whole-GPU ASIC busy fraction, not a
  frame-time share.
- **Do not add 3D% and ASIC%.** They are different engines and can overlap. Use the higher one and
  the throughput multiple for the verdict.

### 6.2 Stage model used for the tables

| Stage | Low | Balanced | Quality | Basis |
|---|---:|---:|---:|---|
| Canvas compose (10 layers) | 0.10 / 0.17 / 0.38 | same | same | measured 1440p 0.168 |
| Capture upload / ring copy | 0.15 / 0.25 / 0.45 | same | same | **est.**; not in the harness |
| NV12 conversion + encoder slot copy + VP blit | 0.55 / 0.90 / 1.80 | same | same | in-process: BGRA slot copy + D3D11 VP blit (est.); 0.730 is the scaled NV12 proxy for the FFmpeg path, not this stage |
| Preview / multiview / projector (amortised) | 0.10 / 0.18 / 0.35 | 0.25 / 0.35 / 0.60 | 0.35 / 0.50 / 0.90 | 360 px aux 0.330, 800×600 0.851; per-mode rates |
| First-pass / analysis | 0.10 / 0.20 / 0.35 | 0.10 / 0.20 / 0.35 | 0.15 / 0.30 / 0.55 | qres ≈ free; full-res adds |
| Occasional read-back / CPU blend allowance | — | — | 0.30 / 0.50 / 1.00 | Quality may use vcam/transition; not a steady-state promise |
| **Total 3D ms (1080p / 1440p / 4K)** | **1.0 / 1.7 / 3.3** | **1.2 / 1.9 / 3.6** | **1.6 / 2.6 / 5.1** | sum, rounded |

Quality's higher figure is the full preview plus projectors/multiview at the user's rates; it is not
an encoder cost. Quality recordings that use P7 + full-res multipass add roughly 0.05/0.10/0.20 ms of
analysis and cut encoder capacity (see §6.4).

### 6.3 Encode capacity and ASIC (in-process NVENC)

| Recipe | 1080p capacity | 1440p capacity | 4K capacity | `enc%` at capacity |
|---|---:|---:|---:|---:|
| **P3** (Low) | 665 fps | 399 fps | 177 fps | ~45% |
| **P5 + qres** (Balanced) | 322 fps | 184 fps | 82 fps | ~48% |
| **P5** (Quality, live) | 302 fps | 167 fps | 74 fps | ~48–50% |
| **P7 + full-res** (Quality recording) | 265 fps | 143 fps | 64 fps | ~47% |

P3 at 1440p is projected from the measured FFmpeg P3/P5 ratio; 4K is projected by pixel count. The
4K numbers are the least certain in this document.

### 6.4 The matrix

Cell format: **3D ms (3D % of frame) / ASIC %**. Budget: 33.33 ms at 30 fps, 16.67 at 60, 6.94 at 144.
Verdict: ● comfortable, ◐ tight, ○ over/not advisable.

#### Low

| | 30 fps | 60 fps | 144 fps |
|---|---|---|---|
| **1080p** | 1.0 (3.0%) / 2% ● | 1.0 (6.0%) / 4% ● | 1.0 (14.4%) / 10% ● |
| **1440p** | 1.7 (5.1%) / 3% ● | 1.7 (10.2%) / 7% ● | 1.7 (24.5%) / 16% ◐ |
| **4K** | 3.3 (9.9%) / 8% ● | 3.3 (19.8%) / 15% ◐ | 3.3 (47.6%) / 37% ○ |

#### Balanced

| | 30 fps | 60 fps | 144 fps |
|---|---|---|---|
| **1080p** | 1.2 (3.5%) / 4% ● | 1.2 (6.9%) / 9% ● | 1.2 (16.6%) / 22% ◐ |
| **1440p** | 1.9 (5.6%) / 8% ● | 1.9 (11.2%) / 16% ● | 1.9 (26.9%) / 38% ○ |
| **4K** | 3.6 (10.7%) / 18% ◐ | 3.6 (21.5%) / 35% ○ | 3.6 (51.6%) / 84% ○ |

#### Quality

| | 30 fps | 60 fps | 144 fps |
|---|---|---|---|
| **1080p** | 1.6 (4.8%) / 5% ● | 1.6 (9.6%) / 10% ● | 1.6 (23.1%) / 24% ◐ |
| **1440p** | 2.6 (7.8%) / 9% ● | 2.6 (15.6%) / 17% ● | 2.6 (37.5%) / 41% ○ |
| **4K** | 5.1 (15.3%) / 19% ◐ | 5.1 (30.6%) / 39% ○ | 5.1 (73.5%) / 94% ○ |

### 6.5 Reading the matrix, honestly

- **1080p and 1440p at 60 are the comfortable zone.** Low and Balanced leave 89–94% of the 16.7 ms
  frame to the game; Quality leaves 84–90% at 1080p/1440p.
- **The encoder is not the problem at 60.** Even Quality at 4K keeps the ASIC below ~40%, but the
  *capacity* is only 74 fps, i.e. 1.23× real time. That little margin is what makes 4K60 Quality
  "over", not the ASIC percentage alone.
- **144 fps changes the verdict quickly.** Balanced at 1440p144 has only 1.28× encode capacity and
  spends 27% of the frame in 3D; Quality cannot encode 1440p144 at all (167 fps capacity is 1.16×).
  Low is the only mode that stays plausible at 1440p144.
- **4K144 is out of reach.** Low spends 48% of the 6.94 ms frame and the ASIC is ~37% busy with only
  177 fps of capacity (1.23×). No preview setting fixes the encoder copy or the 4K composition. The
  UI should show ○ and explain "lower the output to 1440p144 or the frame rate to 60".
- **Balanced and Quality differ more in 3D than in ASIC.** The lever is preview/projector/readback
  work, not the preset. Do not sell "P3 saves your game" as the main win; sell "we stopped doing
  work that only existed for the UI".

### 6.6 Spikes that are not in the per-frame totals

| Event | 1080p | 1440p | 4K | At 60 / at 144 |
|---|---:|---:|---:|---|
| BGRA read-back | 1.58 | 2.33 | 5.24 est. | 9–31% / 23–75% |
| NV12 read-back | 0.6 est. | 0.9 est. | 1.85 est. | 4–11% / 9–27% |
| Fade + read-back + re-upload | ~2.7 | 3.97 | ~8.9 est. | 16–53% / 39–128% |
| Luma + read-back | ~3.2 | 4.44 | ~9.8 est. | 19–59% / 46–141% |
| Nested scene, bounded 720p | 8.69 | 8.69 | 8.69 | 52% / 125% |
| Full-screen 4K source projector | — | — | ~14 est. | 84% / 202% |
| Virtual camera due frame (BGRA read-back) | 1.58 | 2.33 | 5.24 | 9–31% / 23–75% |

The mode's biggest real-world win is avoiding these rows, not shaving 0.1 ms off a preview blit.

## 7. UI / UX

### 7.1 One preset, with the details one click away

Put it at the top of **Settings → Video**, above resolution:

```
Low GPU / streaming mode
( ) Off   (•) Low   ( ) Balanced   ( ) Quality
Caps what Ferrous Studio draws on screen. Your stream and recording are not changed.
▸ What this mode changes
    Preview          30 fps, 640 px      (10 fps / 480 px while another window is in front)
    Vertical preview 360 px
    Multiview        Not opened by the mode (2 thumbnails/s, 240 px if you open it)
    Projector        10 fps at the item's size
    Hidden sources   stop after 3 s (with their audio; keep-running sources are never stopped)
    Encoder          P3, 2 B-frames, qres — suggested, not applied
    Estimate at 1440p60: 1.7 ms 3D (10% of the frame) + ~7% NVENC
[ ] Reduce the preview automatically if frames are late
[ ] Show per-stage GPU times in Stats
⚠ A nested scene is visible. It composes on the CPU (8.7–16.4 ms measured).
  [Show what's expensive]   [Apply low-load encoder settings…]
```

- The four-way combo is the **single preset**. Off is the default; nothing changes for existing users.
- The advanced block is a list, not a second set of controls: each row explains what the mode chose
  and why. Hover text on every row (see §7.2).
- The estimate line is live: it recomputes when canvas/output/fps or the mode changes, using §6. It is
  labelled "estimate" and never blocks a setting.
- The warnings are inline, with a link to the offending source/scene/filter.

### 7.2 Per-setting explanations (use these as the hover strings)

| Setting | Explanation |
|---|---|
| Low GPU / streaming mode | "Caps how often and how large Ferrous Studio redraws its own preview and multiview. It does not change your stream or recording." |
| Preview rate | "Preview only. 30 fps halves the preview's cost; the output stays at its own frame rate." |
| Preview resolution | "Preview only. A smaller preview is softer in this window, not in the output." |
| Inactive preview | "While another window is in front, the preview drops to a lower rate. Nobody is watching it." |
| Multiview rate | "Thumbnails refresh one scene at a time. 2 per second is enough to see what's live." |
| Projector rate | "The projector window only. Lowering it does not affect the stream." |
| Pause hidden sources | "Stops captures and browser pages that no canvas shows after a few seconds. Switching back takes a moment." |
| Encoder preset | "P3 is 2.2× faster than P5 for 0.03% SSIM at the same bitrate. It changes the file/stream, not the preview." |
| Multipass qres | "A quarter-resolution first pass: measured faster and slightly better here. Full-resolution is a recording setting." |
| Look-ahead | "Off for live: no measured quality gain at stream bitrates, and it adds latency and GPU work." |
| B-frames | "2 is the safe default. 4 is worse in every measured metric." |
| Adaptive quantisation | "Spatial AQ runs on the encoder ASIC and costs no measured throughput. Keep it on." |
| Zero-copy encoding | "Encodes on the GPU without copying frames. Turn off only if a recording misbehaves." |
| Canvas resolution | "What scenes are drawn on. Changing it changes framing and text sharpness in the output." |
| Output resolution | "What the encoder sends. Lowering it lowers the stream's resolution." |
| Browser size / fps | "The page is rasterised at this size and rate. It changes what the output shows." |
| Transition | "A transition blends two frames on the CPU and reads them back. At 1440p it can cost more than a 60 fps frame." |
| Nested scene | "Composed on the CPU and uploaded. Measured 8.7–16.4 ms; prefer moving the items into the parent or a Source Clone." |
| HDR | "HDR displays are tone-mapped to SDR 8-bit at capture. This is not a quality setting." |

### 7.3 Warning rules

Show a warning chip when the mode is not Off and any of these is true:

- **Transition**: the scene/collection transition is not Cut and `canvas_pixels > 1920×1080` or
  `fps > 60`; severity rises for Luma, Stinger and Matte. Text: estimated extra ms and share of the
  frame.
- **Nested scene**: any visible item whose source is `Scene { .. }`. Text: bounded 8.69 ms / full
  canvas estimate, and the suggestion.
- **CPU-forcing filter**: enabled `VideoFilter::Plugin` or `BackgroundRemoval` on a visible item
  (these need pixels on the CPU, so the frame is read back, filtered, and uploaded). Colour, chroma,
  scroll and LUT are cheap on the GPU; identity filters are already elided.
- **Browser source**: width × height > 2× the on-canvas pixel area, or fps > canvas fps.
- **Duplicate capture**: two visible sources capturing the same monitor/window/game.
- **Zero-copy unavailable**: NVIDIA encoder selected, but `zero_copy_encoding` off, CPU renderer, or
  `custom_args` non-empty. Text: "Low GPU mode cannot keep the zero-copy path; expect an extra
  read-back and upload per frame."
- **Budget**: the model says ◐ or ○ for the current canvas/output/fps/mode. Text gives the stage that
  dominates and the cheapest explicit change (lower output fps, match canvas, remove nested scene).

Warnings never auto-fix. Each has a one-click action where safe, with a diff.

### 7.4 Per-stage GPU ms

Extend the Stats dock (it already shows `GPU compositing`, `Frame time` and `GPU wait`):

```
Low GPU
  Frame budget        11.6 / 16.7 ms
  Canvas compose      0.17 ms   (GPU timestamp)
  Vertical canvas     0.00 ms   (off)
  NV12 conversion     0.55 ms   (GPU timestamp)
  Previews / monitors 0.08 ms   (estimate; exact only when timed)
  Read-back wait      0.20 ms
  Encoder             NVENC, P5 qres, 2 B-frames, speed 1.00x
  Verdict             comfortable (3D ~10% + ASIC ~7%)
  [Why?]              mode Low, adaptive level 0
```

- The data exists (`GPU_PASSES` times the vertical canvas and NV12 conversion; `EngineStatus` already
  has the main `gpu_ms` and `gpu_wait_ms`). Exposing the vertical/NV12 values in `EngineStatus` and
  drawing the rows is engine + UI only.
- `Previews / monitors` needs the auxiliary preview pass timed by `ferrous-render` to be exact;
  until then show the §6 estimate and label it.
- `Encoder copy/VP` is outside wgpu timestamps (D3D11 video processor). Do not fake it. Show encoder
  speed / output delay and, if available, the NVENC ASIC % from the system monitor.
- Turning this on calls `Engine::set_system_monitor_active(true)`, which already enables timestamps
  and 1 Hz sampling. The measured cost of timestamps is within noise (~0.02–0.04 ms).

### 7.5 Status bar

A small persistent badge while the mode is on:

```
Low GPU: preview 30 fps · 640 px · multiview off     Output unchanged: 1080p60 · P5 · 12 Mbps
```

Clicking it opens the advanced block. If adaptive has stepped down: `Low GPU: preview 15 fps (reduced
automatically)`. If the user changes the preview in View → Preview, show the effective value and
"capped by Low GPU mode", not a silent override.

## 8. File-by-file implementation plan

Sizes: **S** ≤ ~150 changed lines plus tests, **M** ≤ ~500, **L** more or cross-crate. "Renderer"
means `ferrous-render`/`ferrous-capture` GPU code; everything else is settings, engine policy, or UI.

### PR 1 — policy, caps and budget readout (no output pixels change)

| File | Change | Size | Tests |
|---|---|---|---|
| `crates/ferrous-core/src/settings.rs` | Add `GpuMode { Off, Low, Balanced, Quality }`, `LowGpuSettings { mode, adaptive, pause_hidden }`, `Settings.low_gpu`, `#[serde(default)]` = Off. Nothing in `sanitize` unless a value is added. Keep it **out of `VideoSettings`**. | S | Partial/old JSON loads as Off; round-trip; defaults sane. |
| `crates/ferrous-core/src/gpu_budget.rs` (new) | Pure `GpuCaps`, `GpuEstimate`, `AdaptiveLevel`; `mode.caps()`, `estimate(canvas, output, fps, mode)`, `verdict()`. Constants carry comments citing `OBS-WINS`/`STREAM-PATH`. No I/O, no GPU. | M | Monotonic caps (Low ≤ Balanced ≤ Quality); estimates rise with pixels/fps; 1080p60 Low is ●; 4K144 Low is ○. |
| `crates/ferrous-core/src/lib.rs` | `pub mod gpu_budget;` and re-exports. | S | — |
| `crates/ferrous-engine/src/lib.rs` | Add `Shared.monitor_rates: Mutex<MonitorRates { multiview, projector }>`, `Shared.multiview_width: AtomicU32` (replaces the hard-coded `MULTIVIEW_PREVIEW_WIDTH = 360`), `set_monitor_rates`, `set_offscreen_warm(bool)`, `set_source_idle_grace(Duration)`. Replace the hard-coded 100 ms (multiview), 33 ms (projector) and `IDLE_GRACE`. Gate the `link_targets.extend(all scenes)` that warms every scene's sources behind `offscreen_warm`. | M | Multiview/projector intervals and thumbnail width are honoured; with warm off, an offscreen scene's source is not started; idle grace is honoured; `keep_running` still wins. |
| `app/src/low_gpu.rs` (new) | `AdaptiveState::observe(&EngineStatus, budget, mode) -> Level` with hysteresis; `effective_preview(ui, dock, mode, level)`; badge/warning strings. Pure, no egui drawing. | M | Step-down needs 2 samples; recovery needs 30 s and is one step; level 2 caps at 15 fps/480 px; never returns 0 width/fps. |
| `app/src/app.rs` | After applying settings (and when the mode changes), call the engine setters. In `sync_preview_config`, take `min(user/dock, mode caps, adaptive level)`. Tick the controller at 1 Hz from `status()`; reset on mode change. Add the status-bar badge. Keep the "preview only" path free of any encoder/output call. | M | Compile-time; manual: start a stream, switch mode, stream never reconnects (no `pipeline_changed`). |
| `app/src/settings_ui.rs` | Add the combo + advanced list + estimate at the top of `video_tab`; add the two checkboxes; add an `INDEX` entry; route `SettingsAction::Apply` unchanged. | M | `index()` still points at real tabs; default settings serialize with Off. |
| `app/src/docks.rs` | Preview menu shows effective caps and why; add `Low GPU` and `Frame budget` to `STAT_GROUPS`/`stats_dock` (from `render_ms`, `fps` and the §6 estimate). | S | Rendering builds; no new engine data needed. |
| `crates/ferrous-engine/tests/record_e2e.rs` | Optional but valuable: record the same synthetic scene with preview enabled and disabled; assert the same frame count, resolution and encoder recipe, and no missed frames caused by the preview. | S | e2e; can be `--ignored` if slow. |

**Ships without a renderer change:** all of PR 1. The engine already has the status fields, the
preview is app-driven, the multiview/projector intervals are plain `Instant` checks, and hidden-source
pause already exists.

**PR 1 acceptance:** toggling the mode during a live stream/recording does not reconnect or change
the bitstream settings; the preview visibly caps; multiview/projector slow down; no output frame is
lost; Stats shows the budget.

### PR 2 — encoder recipe, warnings and richer stage timings (explicit output work)

| File | Change | Size | Tests |
|---|---|---|---|
| `crates/ferrous-engine/src/lib.rs` | Live `zero_copy_config` uses `Multipass::Qres` instead of `Off` for live targets (measured 294 vs 276 fps at 1080p, VMAF +0.33). Keep full-res multipass for P6/P7 recordings. This is a **code default**, not a per-mode switch. | S | Extend `a_live_rate_control_change_is_in_place_but_a_preset_change_is_structural` with a `multipass == Qres` assertion for stream/replay and `Full`/`Qres` for recordings; the NVENC hardware test already covers the session. |
| `app/src/settings_ui.rs` | "Apply low-load encoder settings…" button: sets `draft.stream.encoder.preset` (P3 for Low, P5 for Balanced/Quality) and `b_frames = 2`; leaves bitrate, rate control, codec, keyframe, output size untouched. Show a diff before applying. | S | Diff text is pure and tested; applying only touches the two fields. |
| `app/src/app.rs` | Transition editor warning (cost estimate by kind/canvas/fps); nested-scene warning in the scene item properties; duplicate-capture and zero-copy-unavailable warnings; budget verdict chip. | S/M | Pure `warning_for(...)` functions unit-tested. |
| `app/src/filters_ui.rs` | Warn on enabled `Plugin` / `BackgroundRemoval` filters (they force CPU frames); explain that colour/chroma/scroll/LUT are GPU-cheap and identity filters are elided. | S | Warning predicate test. |
| `app/src/app.rs` (source properties) | Browser size/fps warning and "Shrink to display size" action; capture-source "recommend 30 fps" hint (does not apply). | S | Predicate test. |
| `crates/ferrous-engine/src/lib.rs` + `app/src/docks.rs` | Expose `vertical_gpu_ms` and `nv12_gpu_ms` (already collected in `GPU_PASSES`) in `EngineStatus`; add the Stats rows. | S/M | Values appear when timings are on; `n/a` otherwise. |
| `crates/ferrous-render/src/gpu.rs` | Optional: time the auxiliary preview pass so `Previews / monitors` is exact rather than estimated. Same timestamp pattern as the main pass. | S | Existing render timing tests; no pixel change. |
| `crates/ferrous-render/src/gpu.rs` + `ferrous-nvenc` | **Not in this PR:** feed the compositor's NV12 to the in-process encoder (removes a BGRA copy + VP blit, 5.2–9.2 MB/frame and one blit per encoder). It changes the colour pipeline and needs the live session switch; it is an M/L follow-up with a quality test. | L | Benchmark SSIM/PSNR against the current path; session-switch test. |

**Ships without a renderer change:** the `qres` default, the preset diff/action, all warnings, and
the vertical/NV12 stage rows. Only the exact preview timing (optional) and the NV12-input encoder
need renderer work; the latter is explicitly deferred.

### 8.1 Data structures (sketch)

```rust
// ferrous-core/src/settings.rs
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum GpuMode { #[default] Off, Low, Balanced, Quality }

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct LowGpuSettings {
    pub mode: GpuMode,
    /// Step the preview/monitor caps down when Ferrous misses its frame budget.
    pub adaptive: bool,
    /// Stop sources that no canvas shows after the mode's grace period.
    pub pause_hidden: bool,
}
impl Default for LowGpuSettings { /* Off, adaptive true, pause_hidden true */ }

// Settings gains:
// #[serde(default)] pub low_gpu: LowGpuSettings,
```

```rust
// ferrous-core/src/gpu_budget.rs
pub struct GpuCaps {
    pub preview_fps: u32,
    pub preview_width: u32,
    pub vertical_width: u32,
    pub inactive_preview_fps: u32,
    pub multiview_fps: u32,
    pub multiview_width: u32,
    pub projector_fps: u32,
    pub idle_grace: std::time::Duration,
    pub warm_offscreen_scenes: bool,
}
impl GpuMode { pub fn caps(self) -> Option<GpuCaps> { /* Off/Quality => None */ } }

pub struct GpuEstimate {
    pub capture_ms: f32,
    pub compose_ms: f32,
    pub conversion_ms: f32,
    pub preview_ms: f32,
    pub analysis_ms: f32,
    pub readback_allowance_ms: f32,
    pub total_ms: f32,
    pub frame_ms: f32,
    pub asic_pct: f32,
    pub encode_capacity_fps: f32,
    pub verdict: Verdict, // Comfortable | Tight | Over
}
pub fn estimate(canvas: (u32, u32), output: (u32, u32), fps: u32, mode: GpuMode) -> GpuEstimate;

pub enum AdaptiveLevel { None, Reduced, Minimum }
pub fn apply_level(caps: &GpuCaps, level: AdaptiveLevel) -> GpuCaps;
```

```rust
// app/src/low_gpu.rs
pub struct AdaptiveState { level: AdaptiveLevel, over: u8, under_since: Option<Instant> }
impl AdaptiveState {
    pub fn observe(&mut self, st: &EngineStatus, budget_ms: f32, now: Instant) -> AdaptiveLevel;
}
```

### 8.2 Sequencing and guardrails

1. Land PR 1 behind the Off default. No existing profile changes; no output change.
2. Add a debug assertion/log in `sync_preview_config` that the effective preview is never used by
   output/encoder decisions. PR 1 must not touch `program_bgra`, `takes_nv12`, `needs_bgra`, encoder
   requests or output configs.
3. PR 2's `qres` change is a one-line default with the benchmark citation in the commit message and
   a release note. Do not put it behind the mode; it is the measured better default for everyone.
4. The preset action is the only place PR 2 writes an output setting. Keep it in the Settings draft
   so it follows the normal Apply/OK path and is saved to the profile.
5. Re-run `stream_settings` and record the exact numbers on the target machine before publishing any
   table in user-facing docs.

**App defaults.** Do not change `VideoSettings::default` (1080p60, GPU renderer, zero-copy and GPU
priority on): those are the settings the measurements assume. `LowGpuSettings::default` is Off, so a
new install behaves exactly as today. If the product wants Low on by default for laptop/new-user
profiles, do it in the first-run setup as an explicit recommendation ("This PC is sharing a GPU with
your game; turn on Low GPU mode?") after the benchmark, not silently in `Default`. The status bar and
the Settings estimate are the discovery path for everyone else.

## 9. Risks and mitigations

### 9.1 Preview-only changes are safe (but prove it)

Preview rate/size, multiview rate, projector rate and adaptive levels do not feed the encoder. They
change `PreviewConfig` and the engine's `Instant` thresholds. The existing engine already captures the
program preview before it composes auxiliary pictures (`program_window_preview` at
`ferrous-engine/src/lib.rs:3209`), and the multiview/projector use `compose_auxiliary_preview`, which
does not touch the program memo. The hidden-source pause is already the production behaviour.

Residual risks: a preview composition still uses the shared compositor and can evict a memo entry or
change source timing. The existing tests cover "hidden vertical preview composes nothing" and
"multiview keeps `preview_rgba` size"; add the record-e2e check above. Do not assume: verify frame
count and encoder recipe with the preview on and off.

### 9.2 Automatic encoder changes are not safe

- Preset, tuning, input/output size, fps, GOP and B-frame-reference changes are structural
  (`Config::reconfigure_plan` → `NeedsReinit`). The engine's live path logs and keeps the old
  session; a forced change would need a new NVENC session and an output reconnect.
- Bitrate/VBV/AQ/look-ahead shrink *can* reconfigure live (1.95 ms without B-frames, 3.85 ms with),
  but changing them changes the output the user chose. Not acceptable as an automatic action.
- Shared encoders are keyed by the exact recipe (`EncoderKey`). Changing one consumer's preset can
  detach it from a shared hub and create a second encoder session; two sessions cost two slot copies
  and may hit the consumer-card session limit. This is the opposite of a GPU saving.
- Recording/replay keyframes and segment boundaries depend on GOP; changing them live is visible in
  the file.

Mitigation: automatic adaptation is preview/monitor-only. The encoder guidance is an explicit button
with a diff. Document the measured deltas so the choice is informed.

### 9.3 HDR and canvas changes affect output

- HDR tone-mapping off = clipped highlights. There is no "HDR mode" to switch; leave it alone.
- Canvas resolution changes layout, text/browser rasterisation and the scaling to output. It also
  restarts the render thread and is refused while live by design.
- Output resolution changes what the service receives. Never adaptive.

Mitigation: canvas/output changes are only ever one-click actions with an explicit "this changes the
output" warning and a before/after diff; HDR is not offered as a mode at all; none of them are part of
the adaptive loop.

### 9.4 User confusion

| Confusion | Mitigation |
|---|---|
| "Low GPU made my stream worse." | The UI says, in the mode block and the status bar, "Output unchanged: 1080p60 · P5 · 12 Mbps". The advanced list shows every cap is preview-only. |
| "My preview is blurry." | Show the effective value and why; allow a per-mode override; never silently override a user's View → Preview setting — display "capped by Low GPU mode (30)". |
| "I turned it off and my preview is still 15 fps." | The mode never writes `UiSettings`; caps are a runtime `min`. Turning it off restores the user's values immediately. |
| "Adaptive didn't help." | After level 2, stop and name the remaining cost (nested scene, transition, encoder, source). Do not keep degrading invisible things. |
| "Why is my 4K144 still laggy?" | Show the ○ verdict and the numbers before the user starts: 48% 3D and 1.23× encoder capacity. Offer 1440p144 / 4K60 as explicit choices. |
| "The encoder preset changed by itself." | It never does. Only the explicit button, with a diff. |

### 9.5 Other risks

- **Multiview cold thumbnails.** With offscreen warming off, a scene whose sources are not running
  shows a blank/stale thumbnail until it is shown. Mitigation: the mode does not open multiview; if
  the user opens it, it runs at 2/s and cold tiles say "not running" rather than black. Optionally
  warm one scene at a time before its turn (M follow-up).
- **Source pause looks like a crash.** A source stopped after 3 s can take a moment to restart on a
  scene switch. Keep `keep_running`, keep audio semantics unchanged, and do not pause the program,
  studio or transition-target scenes.
- **Adaptive oscillation.** 2-sample degrade, 30 s recover, one step per 30 s, reset on mode change.
  Prefer a stable slightly-reduced preview over flapping.
- **Estimates presented as measurements.** The 4K column, capture upload, HDR tone-map and encoder
  copy/VP are estimates. Label them in the UI and keep the measured numbers in this doc with their
  provenance. Re-measure on the target machine before quoting exact milliseconds in release notes.
- **Settings compatibility.** `#[serde(default)]` and a top-level field mean old profiles load with
  Off. Add a test. Do not put the mode in `VideoSettings`; that would make toggling it restart the
  render thread and be refused while live.
- **Quality mode is not a throttle.** It leaves the user's preview/projector settings alone and only
  adds warnings/estimates. It exists as the "maximum quality, here is what it costs" reference; do
  not describe it as a low-GPU mode.

## 10. What to measure next

1. Re-run `stream_settings` on the target machine for P3 and P5+qres at 1080p/1440p/4K, in-process
   only, so the capacity table stops projecting 4K from pixels.
2. Measure a real WGC game capture upload and a browser source decode at 1080p60 to replace the
   "capture upload" estimate in §6.2.
3. Measure the HDR tone-map pass at 1440p/4K.
4. Add a record-e2e: preview on vs off, same scene, compare packet count, resolution and encoder
   recipe; assert zero additional missed frames.
5. Time the auxiliary preview pass and, if practical, the D3D11 video-processor blit, so the Stats
   rows are real rather than estimated.
6. After the NV12-input encoder follow-up, measure the removed BGRA copy/VP blit and re-run the
   quality guardrail (the compositor's NV12 and the VP's NV12 differ by rounding).

## Appendix A — data provenance

| Claim | Source |
|---|---|
| Compose 0.168 ms at 1440p, 10 layers, GPU only | `OBS-WINS.md`, frame-level GPU paths |
| Read-back 1.58 ms at 1080p, 2.33 ms at 1440p | `STREAM-PATH.md` §4.1 |
| NV12 read-back ~0.6/0.9 ms (est.) | `STREAM-PATH.md` §4.1 |
| Scaled NV12 0.730 ms (1440p→1080p), 0.555 ms (→720p) | `OBS-WINS.md`, after-only paths |
| Aux preview 0.330 ms (360×203), 0.851 ms (800×600) | `OBS-WINS.md` §5 and after-only table |
| Fade 1.636 ms, luma 2.110 ms, cold luma 3.150 ms at 1440p | `OBS-WINS.md` per-change probes |
| Nested 16.400 ms full / 8.692 ms bounded 1280×720 | `OBS-WINS.md` frame-level table |
| Test pattern 1.743 ms per `latest_frame()` at 1440p | `OBS-WINS.md` |
| P5 302 fps / 3.31 ms, qres 322 fps / 3.11 ms, P7 full 265 fps at 1080p; P5 167 / qres 184 / P7 full 143 at 1440p | `STREAM-PATH.md` §5.1–5.2 |
| P3/P5 ratios 2.2× (1080p), 2.39× (1440p) | `STREAM-PATH.md` §6 |
| `enc%` 37–50 across the matrix; ASIC not the 60 fps constraint | `STREAM-PATH.md` §7–9 |
| 4 B-frames is the clear regression | `STREAM-PATH.md` §6 |
| Live reconfigure 1.95 ms / 3.85 ms | `OBS-WINS.md` §10 |
| Zero-copy path removes PCIe traffic; in-process is the OBS model | `STREAM-PATH.md` §2.1, §4.2 |
| HDR tone-map at WGC start | `ferrous-capture/src/hdr.rs`, `wgc.rs` |
| Preview/multiview/projector current rates | `ferrous-engine/src/lib.rs` (100 ms, 33 ms, `preview_is_due`) |
| Hidden source pause, `keep_running`, 10 s grace | `ferrous-engine/src/lib.rs` (`IDLE_GRACE`, `sync_sources`) |
| Live `qres` is currently off | `ferrous-engine/src/lib.rs::zero_copy_config` (`Multipass::Off` for live) |
| Preset change is `NeedsReinit` | `ferrous-nvenc/src/lib.rs::reconfigure_plan` |
| Browser source is a PNG screencast decoded on the CPU | `ferrous-capture/src/browser.rs` |
| Per-source capture fps limit exists | `SourceConfig::{Display,Window,Game}Capture { max_fps }`, `capture_limit_ui` |

## Appendix B — mode caps at a glance

| | Off | Low | Balanced | Quality |
|---|---|---|---|---|
| Preview fps / width | user / dock | 30 / 640 | 60 / 960 | user / dock |
| Inactive preview | 30 fps | 10 / 480 | 15 / 640 | 30 fps |
| Vertical preview width | dock | 360 | 480 | dock |
| Multiview | 10/s, 360 px, warm | not opened by the mode (2/s, 240 px if opened, no warm) | 5/s, 300 px, no warm | 10/s, 360 px, warm |
| Projector | 30/s | 10/s at the item's size | 20/s at the item's size | 30/s |
| Hidden source grace | 10 s | 3 s | 5 s | 10 s |
| Encoder suggestion | user | P3, 2 B, qres | P5, 2 B, qres | P5 live / P7 full record, 2 B, qres |
| Adaptive preview cuts | no | yes | yes | no |
| Warnings | no | yes | yes | yes |
