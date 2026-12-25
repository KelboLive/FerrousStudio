# DIAGNOSIS — `ferrous_qt.exe` at 95.8 % 3D with an empty dock layout

**Status:** diagnosis + proposed patch. Nothing built or run (the task forbids `cargo`, `cmake`,
`git`, `ferrous_qt.exe`); every claim below is from code reading, and the numbers in §8 are the
ones that have to settle it.
**Written:** 2026-12-05. Branch `ui/modern-shell`.
**Symptom:** 95.8 % 3D (peak; graph spiky 50–90 %), CPU 0.2 %, window with **no docks open**, during a
30-minute NVENC soak. Same machine: idle shell 0.5 %, steady 1080p60 record with the layout up
12.2 % (peak 18 %), 0 missing frames.

---

## 0. Verdict

**A closed Preview dock is still a consumer as far as the engine is concerned: the shell requests the
shared program ring once (`Main.qml:492`, `:1772`) and never withdraws it, so `shared_wanted` counts
as a `main_reasons` entry (`lib.rs:4398`) and the engine composes + publishes a full canvas every
render tick for a ring no window holds — with the CPU preview also never re-enabled for the real
idle case, so there is nothing left that can drop the canvas back to `main_idle`.**

Confidence: **high** that this is the invariant being violated (`§7.5 idle stays idle`,
`gpu.rs:1083-1084` — the API that would prevent it exists and is only wired for the *Preview* target,
never for *Program*). Confidence: **medium** that this is 100 % of the 95.8 % — the counter set we
have cannot yet separate "engine passes are expensive" from "the shell's present path is expensive"
(see §5, §8: `main canvas rendered` vs `GPU per pass: main canvas`).

One-sentence version: **nothing paces the *decision* to compose — only the clock — and a requested
ring counts as a consumer, so an empty shell composes, publishes and BGRA-reads-back a full canvas
at the render clock for nobody.**

---

## 1. What the existing log already says (from the report)

| Line | Meaning | Where it is produced |
|---|---|---|
| `main canvas rendered 100% of frames; kept on by: main preview or projector window 100%, stream or recording X%` | Every tick composed the program canvas, and the *preview* reason was true on every one of them — while no window displayed a preview. | `lib.rs:496-510` |
| `readbacks 1.00 (bgra 1.00)` | One **full canvas BGRA** read-back per frame. | counted `gpu.rs:5052-5062`, printed `gpu.rs:307-309` |
| `damage ~80% of 2040 tiles/frame` | 2040 tiles ⇒ canvas is **1920×1080** (60×34 tiles of 32 px, `gpu.rs:1997`), 80 % redrawn — a moving picture, not a stuck one. | `gpu.rs:341-354` |
| `compose passes 1.00` | Exactly one composition per frame — no studio double-compose, no vertical doubling. | `gpu.rs:307` |
| `display is in HDR … captures will be tone-mapped` | Capture ingest converts scRGB → SDR, once per accepted frame. | `hdr.rs:28-35` |

So the engine was doing the *normal* single 1080p composition, plus one BGRA read-back, for a
picture nobody was looking at.

---

## 2. Q1 — with no preview visible and only a recording, what paces the compositor?

**The video clock, and only the video clock.** There is no output-rate gate on composition:

- `let fps = video.fps.clamp(1, 240); let period = 1/fps` (`lib.rs:3808-3809`), and the loop sleeps
  to `next` / re-bases on a missed deadline (`lib.rs:4036-4047`). That is the whole pace. It is
  independent of the display: a 240 Hz panel does not make the engine render at 240 Hz.
- A recording keeps the canvas on through `main_reasons[1]` (`o.record.is_some() ||
  o.stream.is_some()`, `lib.rs:4399`), and one composition feeds every output
  (`lib.rs:4890-4916`). So a recording-only state is correctly paced: one 1080p compose per
  16.7 ms, which is the 12.2 % baseline.
- **The missing gate is "does anything want a picture at all".** That is `main_idle`
  (`lib.rs:4409`), and its first term is `main_due || shared_wanted` (`lib.rs:4398`).
  `shared_wanted` is `requested_shared[Program].is_some() && supported` (`lib.rs:4114`) — the
  *request*, not a holder.

**Unthrottled path?** Not in the render loop. Two adjacent facts matter:

1. `there is no path that renders at the display's refresh` in the engine — `video.fps` is the only
   rate (`lib.rs:3808`). The one way to get a high engine rate is to *set* it (`fps` accepts up to
   240).
2. The **shell** is the unthrottled half: `TextureItem::onTick` runs on a 16 ms timer
   (`textureitem.cpp:674-676`, started at `:719`) and calls `window()->update()` unconditionally
   (`textureitem.cpp:831`), so the Qt scene graph re-presents the whole window continuously and
   Qt presents on the panel's vsync — 240 Hz on this machine — while the engine publishes at 60.
   That is a *shell* cost, and it only exists while the Preview dock exists (it is the price of a
   live preview, see §9/F3).

The failing state is neither: it is the engine composing at 60 Hz (correct rate) **for zero
consumers** (wrong decision).

---

## 3. Q2 — is HDR tone-map + per-frame BGRA read-back expected, and does it explain 95.8 %?

**Tone-map: expected, per accepted frame, at the monitor's resolution, and it cannot explain the
difference between 12.2 % and 95.8 %.**

- It runs on the capture path, once per *accepted* frame, before the frame is handed to the
  compositor (`dxgi.rs:1039-1060`; WGC equivalent `wgc.rs:747-751`), into a ring slot — no extra
  copy.
- Dropped frames never pay it (`dxgi.rs:944-950` skip; `wgc.rs:1180`; brief §3.1 "O13").
- The canvas stays **SDR**: "HDR is tone-mapped on the GPU at ingest, so the canvas is SDR"
  (`PIPELINE-REBUILD-BRIEF.md:108`). One full-screen pass on the duplication surface per frame,
  independent of preview visibility, is a low-single-digit % of a 4070 Ti SUPER. Its cost is
  printed: `tone-mapped N/s avg X ms` (`wgc.rs:230-260`).

**BGRA read-back: not expected in this configuration, and the counter says so.** The read-back
shape is chosen per frame (`lib.rs:4228-4339`): NV12/JPEG-YUV/BGRA/`None`, and BGRA only when
"something on the CPU looks at the picture itself (a CPU encoder, or the virtual camera)"
(`lib.rs:4234-4236`, `program_bgra` at `lib.rs:4333-4339`). With an in-process zero-copy NVENC
recording the expected line is **`readbacks 1.00 (bgra 0.00)`** (the NV12 plane pair counts as one
read-back, `gpu.rs:5070-5077`). `bgra 1.00` means a whole-frame CPU consumer is on
(FFmpeg-process output / CPU encoder / studio / transition / JPEG link) — check the
`[soak]`'s own warning "the in-process zero-copy encoder did not start" (`soak-av.ps1:543-544`).

What the counters *should* look like (binding): one `compose passes 1.00`, `bgra 0.00` for a
zero-copy record, and `main canvas rendered` **only** as high as the outputs need.

---

## 4. Q3 — what "kept on by" means, and can a hidden preview keep the canvas composing?

`main_reasons` is a 9-element bool vector computed each frame (`lib.rs:4395-4408`), counted into
`PerfLog::main_reasons` (`lib.rs:428-434`) and printed as percentages with the label list in
`MAIN_REASONS` (`lib.rs:264-274`, printed `lib.rs:500-510`). `main_idle = !any(reasons)`
(`lib.rs:4409`) is what skips the composition (`lib.rs:4569-4590`).

**Yes, a hidden preview keeps it composing — three ways, two of which are live in the failing run:**

| # | Mechanism | Evidence |
|---|---|---|
| a | The program ring **request** is a reason. `shared_wanted` is the FFI request, not a holder. | `lib.rs:4114`, `:4398` |
| b | Nothing withdraws the request when the dock closes: `sharedPreview.enabled = !nativeFallback` is the only thing ever bound (`Main.qml:492`, `:1772`), and `EnginePreviewSource::probeAndEnable` then calls `previewSharedEnable` and keeps `m_enableRequested` (`enginepreviewsource.cpp:223-265`). | as cited |
| c | The CPU-preview side is wrong in the *other* direction: `ringIsSource()` tests "enabled + supported", not "a window holds it" (`sharedpreviewcontroller.cpp:147-156`), and `setEnabled(false)` deliberately turns the CPU preview **on** ("nothing consumes the ring, so restore the engine's default CPU preview", `sharedpreviewcontroller.cpp:113-116`). So switching the pane off does not make the engine idle, it makes it read back 1280-px CPU frames at `max_fps = 0` = **every rendered frame** (`PreviewConfig::default`, `lib.rs:131-142`). | as cited |

The printed label cannot tell (a) from (c) — both are `main preview or projector window`. That is an
instrumentation gap, and §7 splits it.

The invariant already exists one target over: the **Preview/studio** target refuses to compose
unless a window holds it (`preview_target_due`, `lib.rs:3790-3792`, used at `lib.rs:5023-5031`), and
the compositor documents the rule — "a target nobody displays must not compose" (`gpu.rs:1083-1084`),
"A target composes only while a consumer holds it" (`shared.rs:84-85`). **The Program target never
consults it**: `shared_on` is `rate gate && requested && supported` (`lib.rs:4564-4568`).

---

## 5. Q4 — is the 50–90 % shape rebuilds, shader compiles, or unpaced composition?

None of those three, most likely. The shape is "a few very expensive GPU passes per frame, GPU-bound":

| Candidate | What it would look like | Counter / log that decides it |
|---|---|---|
| **Unpaced composition** (rate too high) | `perf:` fps ≫ the output rate, `interval_ms` < 16.7, `work avg` small, `GPU per pass` small | `perf: {:.1} fps` (`lib.rs:470-478`) — if it reads 60.0, this is excluded |
| **Pipeline / session rebuild storm** (`enable_shared_target_for` re-creating 3 shared textures, epoch churn) | p95/max `work` spikes with the GPU idle in between, `missed`/`lagged` > 0, repeated `shared program target enabled:` / `[engine-preview] gpu epoch A -> B` | `perf: … max … ms, … missed N` (`lib.rs:470-478`), `[engine-preview] gpu epoch A -> B` (`enginepreviewsource.cpp:116-119`, bump `lib.rs:3975-3978`), `sessions {}` in `PipelineCounters` (`gpu.rs:312`) |
| **Shader compilation per frame** | one-off `work max` spike, then flat; **CPU-bound** | `work avg` vs `work max`; CPU % |
| **A per-frame pass is genuinely this expensive** | 60.0 fps, `work avg ≈ 16 ms`, one `compose`, CPU ≈ 0 | `GPU per pass: main canvas X ms …` (`lib.rs:482-495`) — names the pass |

The discriminator that is already in hand: **CPU 0.2 %**. Device rebuilds, PSO creation and
`D3DCompile` are CPU work; a process sitting at 0.2 % CPU and 95.8 % 3D is queueing GPU work and
blocking, i.e. GPU-bound. And the perf line says `compose passes 1.00` at 1080p, so it is not
"more passes", it is "these passes cost ~10–15 ms", which the 12.2 % baseline says they should not.

That is the honest open question the counter set cannot close yet: a 1080p compose + one read-back
is ~2 ms on this part. If `GPU per pass: main canvas` comes back at ~2 ms while Task Manager shows
95.8 %, the load is **outside** the compositor in the same pid (the shell's 240 Hz present path,
the capture tone-map, or the Qt-side work in `TextureItem`), and §8's `gpu-probe` step is what
attributes it. If it comes back at 10–15 ms, the compositor is doing something per frame we have
not seen in the counters (`layer draws` per frame is the next thing to read).

**This does not weaken §0:** with an empty layout the engine should be at `main canvas rendered 0 %`
regardless of what each pass costs. That is the violation to fix first; it also makes the
attribution trivial, because afterwards an empty shell has no engine passes at all.

---

## 6. The defect, stated once

> The engine treats "a ring was requested" as "a picture is wanted". The shell is the only component
> that knows whether a preview is on screen, and it never withdraws the request, so the two together
> keep a full canvas composition (plus, depending on which of the two preview paths is live, a
> full-canvas BGRA read-back or a 1280-px preview read-back) running at the render clock for an
> empty window.

---

## 7. Minimal diff

Three files. `[E]` engine (the invariant), `[S]` shell (the demand signal), `[O]` observability.
Unbuilt; line numbers are from the read of HEAD above.

### 7.1 `[E]` `crates/ferrous-engine/src/lib.rs` — a requested ring only counts while a window holds it

```diff
@@ const MAIN_REASONS  (lib.rs:263-274)
-/// What can keep the main (horizontal) canvas rendering when its preview is hidden.
-const MAIN_REASONS: [&str; 9] = [
-    "main preview or projector window",
+/// What can keep the main (horizontal) canvas rendering when its preview is hidden.
+const MAIN_REASONS: [&str; 10] = [
+    // Split from the ring request: they are different defects and were indistinguishable in the log.
+    "preview readback",
+    "program ring request (held)",
     "stream or recording",
```

```diff
@@ render_loop state (after `let mut last_push = Instant::now();`, lib.rs:3946)
     let mut last_push = Instant::now();
+    // Frames since a window last held the program ring. The shell leases the ring per Qt frame
+    // (acquire in updatePaintNode, release in afterFrameEnd), so "held right now" flickers even
+    // while a preview is on screen; an unheld ring for a whole second is a preview nobody shows.
+    // Same shape as IDLE_GRACE: a grace window, not a per-frame guess.
+    let mut program_unheld_frames = 0u64;
+    const RING_UNHELD_GRACE_FRAMES: u64 = 60;
```

```diff
@@ lib.rs:4394-4412
         let studio_on = shared.studio_scene.lock().is_some();
+        // A requested ring is not a consumer (`gpu.rs` "a target nobody displays must not compose").
+        // The Preview/studio target already refuses to compose unheld (lib.rs:5023-5031); the
+        // program target did not, which is what kept an empty shell composing.
+        if compositor.shared_target_held(CanvasTarget::Program) {
+            program_unheld_frames = 0;
+        } else {
+            program_unheld_frames = program_unheld_frames.saturating_add(1);
+        }
+        let program_ring_wanted = shared_wanted && program_unheld_frames <= RING_UNHELD_GRACE_FRAMES;
         let main_reasons = {
             let o = shared.outputs.lock();
             [
-                main_due || shared_wanted,
+                main_due,
+                program_ring_wanted,
                 o.record.is_some() || o.stream.is_some(),
```

```diff
@@ lib.rs:4551-4568
-        // Per-target rate gate: the program target publishes every frame unless its config asks
+        // Per-target rate gate: the program target publishes every frame unless its config asks
         // otherwise; the preview target defaults to 30 fps, the rate the pane is drawn at.
         let target_due = |target: CanvasTarget| -> bool {
@@
         };
-        let program_ring_due = target_due(CanvasTarget::Program);
-        let shared_on = program_ring_due
+        let program_ring_due = target_due(CanvasTarget::Program);
+        let shared_on = program_ring_due
+            && program_ring_wanted
             && applied_shared[CanvasTarget::Program.index()].is_some()
             && shared.shared_preview_support.lock().supported;
```

Why a grace window and not `held` alone: the lease lasts one Qt frame, so a strict `held` test would
starve a *visible* preview (the engine tick would find `consumers == 0` between the shell's frames).
Why not "drop the request in the engine": the request is the shell's statement of intent, and the
engine must keep working for a second shell that behaves differently — the invariant has to hold in
the engine (`PIPELINE-REBUILD-BRIEF.md` §7.5).

### 7.2 `[S]` `ui-qt/sharedpreviewcontroller.{h,cpp}` — demand, not capability

`.h`:
```diff
     Q_PROPERTY(bool enabled READ enabled WRITE setEnabled NOTIFY enabledChanged)
+    // Whether a window currently shows the Preview pane. The engine's ring is a *request*: it may
+    // only be open while something draws it, or an empty layout keeps the engine composing
+    // (docs/GPU-BUDGET.md; PIPELINE-REBUILD-BRIEF.md §7.5).
+    Q_PROPERTY(bool paneVisible READ paneVisible WRITE setPaneVisible NOTIFY enabledChanged)
@@
     bool enabled() const { return m_enabled; }
+    bool paneVisible() const { return m_paneVisible; }
@@
     void setEnabled(bool enabled);
+    void setPaneVisible(bool visible);
@@
     bool m_enabled = true;
+    bool m_paneVisible = false;
```

`.cpp` — `setEnabled` (line 113-116), `onStatsTick` (line 426), plus the setter:
```diff
-    // With the pane off nothing consumes the ring, so restore the engine's
-    // default CPU preview rather than leaving a silently disabled one behind.
-    if (!enabled)
-        applyCpuPreview(true, true);
+    // With the pane off nothing needs CPU frames either: the engine's default
+    // CPU preview (1280-px compose + per-frame read-back) is *work*, not a
+    // safe side. Only a pane that is on screen may ask for it.
+    applyCpuPreview(enabled && m_paneVisible, true);
@@ void SharedPreviewController::applyCpuPreview(bool wanted, bool force)
+void SharedPreviewController::setPaneVisible(bool visible)
+{
+    if (m_paneVisible == visible)
+        return;
+    m_paneVisible = visible;
+
+    // The ring is a request, not a subscription: withdraw it while nothing draws it.
+    if (m_engine)
+        m_engine->setEnabled(m_enabled && m_paneVisible);
+    // The local gradient is a 60 Hz D3D11 shader; it must not run for a hidden pane.
+    if (m_local)
+        m_local->setPaused(!m_enabled || !m_paneVisible);
+
+    applyCpuPreview(m_enabled && m_paneVisible && !ringIsSource(), true);
+    qInfo().noquote() << "[shared-preview] pane" << (visible ? "shown" : "hidden")
+                      << "| ring"
+                      << (m_engine && m_engine->enabled() ? "requested" : "withdrawn");
+    emit statsChanged();
+}
@@ onStatsTick (sharedpreviewcontroller.cpp:423-426)
     // Only the shared ring avoids the CPU preview. Everything else (local
     // gradient, native child fallback, disabled pane, unsupported/LUID-mismatch
     // ring) may need the engine's CPU frames, so they are on before use.
-    applyCpuPreview(!ringIsSource());
+    // A hidden pane wants neither path.
+    applyCpuPreview(m_enabled && m_paneVisible && !ringIsSource());
```

Not touched: `ringIsSource()` itself. It still means "the ring is the source"; demand is a separate
input, which is the point of the split.

### 7.3 `[S]` `ui-qt/Main.qml` — bind the demand signal

```diff
@@ Main.qml:489-494 (next to the existing editorCovered Binding)
+    // GPU budget: the engine composes a preview only while a window shows it. KDDW reports a
+    // closed or non-current tab as `visible: false`, so this is exactly "is the pane on screen".
+    Binding {
+        target: sharedPreview
+        property: "paneVisible"
+        value: previewDw.visible && root.visible && root.visibility !== Window.Minimized
+    }
+
     onNativeFallbackChanged: {
         sharedPreview.enabled = !nativeFallback
         previewBridge.enabled = nativeFallback
```

`previewDw` is the Preview `KDDW.DockWidget` (`Main.qml:1482`); `Window` is imported
(`Main.qml:4`). `sharedPreview.enabled` stays `!nativeFallback` — it is the feature switch, and the
two must stay separate so a future projector/multiview consumer can want the ring without this pane.

### 7.4 What this does **not** change (deliberately)

- `force_base` keeps using `any_shared_wanted` (`lib.rs:4439`): the ring is still allocated at the
  canvas size while requested, and P0-6 must not shrink under it. VRAM is released by §7.2's
  `setEnabled(false)`.
- The render clock, the outputs' frame push, and `program_bgra` are untouched: a recording-only run
  must stay at the measured 12.2 %.
- `app/` (egui) is not touched.

---

## 8. Measurement plan

### 8.1 Instrumentation

| Switch | What it gives |
|---|---|
| `FERROUS_PERF_LOG=1` | the `perf:` line: fps, `work avg/p95/max`, `missed`, per-stage ms, **`GPU per pass:`**, **`main canvas rendered N% … kept on by:`**, `pipe/frame:` (`lib.rs:470-512`) |
| `FERROUS_GPU_STATS=1` | `PipelineCounters` (`compose passes`, `layer draws`, `readbacks (bgra)`, `damage …`, `sessions`, `vram`) + turns GPU timestamps on (P1-4) |
| `FERROUS_CAPTURE_STATS=1` | `delivered/accepted per s, copies, dropped, tone-mapped N/s avg X ms` (`wgc.rs:230-260`, `dxgi.rs:1187-1199`) |
| `FERROUS_STARTUP_LOG=1` | launch ordering, so a "cold vs warm" difference is visible |
| `powershell tools/gpu-probe.ps1 -Launch` | **per-phase 3D/Copy/VideoEncode %** — attributes the load to a pass, not a process |
| `powershell tools/pipeline-budget.ps1` | the `light` / `projector-idle` / `projector-N` rows, counter-identical comparison |
| Windows perf counter | `GPU Engine(*)\Utilization Percentage` filtered by *this pid* and `engtype_3D` — never the aggregate (GPU-BUDGET §1) |
| `QT_ASSUME_STDERR_HAS_CONSOLE=1` | makes the GUI-subsystem exe's `qInfo` capturable |

### 8.2 The six rows (60 s each, 10 s settle, one run per row)

| # | State | Expected after the fix | Fails if |
|---|---|---|---|
| 1 | idle, layout open, no recording | `main canvas rendered 0 %`; 3D ≤ 1 % (preview only) | `main canvas rendered 100 %` |
| 2 | idle, **empty layout**, no recording | `main canvas rendered 0 %`, `pipe/frame: compose 0.00`, 3D ≤ 0.5 % | any compose |
| 3 | idle, **empty layout**, no recording, 60 s | `[shared-preview] pane hidden \| ring withdrawn` once, then no `[engine-preview]` enable/disable churn | repeated `shared ring stalled; re-requested` (`enginepreviewsource.cpp:364-384`) |
| 4 | 1080p60 NVENC record, **empty layout** | `main canvas rendered 100 %; kept on by: **stream or recording 100 %**, program ring request (held) 0 %`; `readbacks 1.00 (bgra 0.00)` if zero-copy attached; 3D **≤ 13 %** | "preview readback" or "program ring request" present |
| 5 | 1080p60 NVENC record, layout open | unchanged 12.2 % avg / 18 % peak, 0 missing frames, `main canvas rendered 100 %; … program ring request (held) 100 %` | any regression vs the 12.2 % baseline |
| 6 | soak (30 min), empty layout | no 3D row above row 4's ceiling; `missed 0`; no `gpu epoch` lines; `sessions` constant | the original 50–90 % spikes |

### 8.3 Numbers that count as fixed

- **Idle/empty layout:** `main canvas rendered 0 %` and `pipe/frame: compose 0.00`, 3D ≤ 1 % for the
  pid (the shell alone measured 0.5 %).
- **Recording, empty layout:** 3D within ±2 pp of the layout-open baseline (12.2 %), i.e. ≤ 14 %.
  The engine work must be *identical*, because the only consumer is the recording.
- **Recording, layout open:** no change at all (parity guard, GPU-BUDGET §3.5).
- **`perf:` fps** = the configured rate ±0.5, `missed` flat, no `work max` spike > 2× `work avg`.
- **No repeat of `shared program target enabled:` / `gpu epoch`** in a 60 s window (that is the
  "rebuild storm" signature, §5).

### 8.4 The one reading that confirms or kills §0

`main canvas rendered {:.0}% of frames; kept on by: …` (`lib.rs:496-510`)
**while the Preview dock is closed and `[engine-preview] … frames=0 … active=0`**.
100 % ⇒ confirmed: the engine is composing for no consumer.
0 % with the fix, and 3D back to ≈0.5 % in the empty shell, ⇒ fixed.
If it is *already* 0 % in a reproduction and the 95.8 % still appears, §0 is wrong and §5's
attribution (per-pass GPU ms, then `gpu-probe`) is the path.

---

## 9. Notes, risks, follow-ups

- **F1 — starve risk of a strict `held` test.** Documented in §7.1: the shell leases per Qt frame, so
  the grace window is not decoration. Do not "simplify" it to `held` alone without measuring a
  visible preview's rate against `[shared-preview-stats] path=engine…`.
- **F2 — the shell's CPU-preview default is inverted.** `setEnabled(false)` turning the CPU preview
  **on** (`sharedpreviewcontroller.cpp:113-116`) is a second, independent way to spend GPU for
  nothing (1280-px compose + read-back at `max_fps = 0`, `lib.rs:131-142`). §7.2 fixes it, but the
  same reasoning applies to `nativeFallback` (the child-HWND path *does* need CPU frames) — the
  `m_paneVisible` term handles it because the fallback only exists while the pane is visible.
- **F3 — the shell re-presents at the panel rate.** `TextureItem::onTick` calls `window()->update()`
  every 16 ms (`textureitem.cpp:831`), so Qt presents the whole window on every vsync (240 Hz here)
  while a preview exists, against an engine that publishes at 60. That is *by design* for a live
  preview ("The consumer renders on Qt's own vsync, so the two are intentionally decoupled",
  `videoproducer.cpp:634-635`) but it is 4× the presentation work on a 240 Hz panel and belongs in
  the startup/UI budget review, not in this fix. Do not gate it on `m_engineSource->active()`: the
  first paint is what creates the lease, so gating it deadlocks the cold start.
- **F4 — `2040 tiles` pins the canvas to 1080p**, so "compose at 4K" is ruled out; do not chase
  resolution.
- **F5 — `bgra 1.00` deserves its own follow-up** even after this fix: with a zero-copy NVENC record
  it should be `bgra 0.00`. If the soak fell back to the FFmpeg-process output
  (`soak-av.ps1:543-544`), that read-back is expected but should be reported, not silent
  (`GPU-BUDGET.md` §1: read back only what the frame needs, brief §7.4).
- **F6 — do not "fix" this by lowering `video.fps`.** The clock is correct (§2); the decision is
  wrong. A lower rate would mask the invariant violation and cost real frames on a legitimately
  consumed preview.
- **F7 — the `--verify` suite** has an idle assertion path already (`lib.rs:7495` tests:
  `an_unheld_preview_target_does_not_compose`); add the program-ring twin there and a Qt verify case
  that closes every dock, starts a record, and asserts `main canvas rendered` reasons do not contain
  "preview readback".

---

## 10. Report line

> Most likely cause: the Preview dock's shared ring is *requested* once and never withdrawn, and the
> engine counts a request as a `main_reasons` consumer (`lib.rs:4398`) instead of asking whether a
> window holds it (the guard the Preview/studio target already has, `lib.rs:5023-5031`,
> `gpu.rs:1083`), so an empty shell composes — and BGRA-reads-back — a full 1080p canvas every render
> tick for nobody.
>
> Diff: `docs/archive/wip/gpu/DIAGNOSIS.md` §7 — `crates/ferrous-engine/src/lib.rs` (held-or-grace gate for
> the program ring + split reason labels), `ui-qt/sharedpreviewcontroller.{h,cpp}` and
> `ui-qt/Main.qml` (`paneVisible` demand signal that withdraws the ring and the CPU preview).
>
> Confirming counter: `main canvas rendered {:.0}% of frames; kept on by: …` (`lib.rs:496`) reading
> 100 % while the Preview dock is closed and `[engine-preview]` reports `frames=0 active=0`.
