# AUDIT — the preview present path: what makes the shell repaint at ~130 Hz, and what "U1 conditional idle tick" can save

**Status:** read-only audit of `ui-qt/` on `ui/modern-shell`, 2026-12-05 (no build, no launch, no
`git`). Supersedes the earlier 95 %-hunt in this file: the peak is **engine-side** and is settled by
the acceptance matrix, so this document keeps only the material that is still live — the 6.1 % idle
cost with the pane up, which `docs/GPU-BUDGET.md` files as **U1 "conditional idle tick: fewer
full-window repaints → lower 3D usage"**.

**Corrected 2026-12-07:** the offscreen preview layer + `MultiEffect` mask in §3's cost table was
removed from `PreviewPanel.qml` (C3: the picture draws straight into the window, four anti-aliased
`Shape` corner slivers replace the mask). The row and the fill model below are updated; the
per-phase `gpu-probe` before/after for C3 itself is still owed, so nothing here claims a measured
C3 win.

## 0. Where the numbers stand (the matrix that closed the 95 % question)

`%TEMP%\ferrous-gpu-matrix-083532\matrix.txt` (per-engine, per-pid, `tools/gpu-probe.ps1` style):

| State | 3D avg / max | engine counters in the same window |
|---|---|---|
| new idle, **pane up** | **6.1 % / 10.8 %** | `60.0 fps`, `GPU per pass: main canvas 0.02 ms x284`, `compose passes 1.00`, `canvas copies 1.00`, `readbacks 0.00`, `kept on by: program ring request 100 %` |
| new idle, **pane hidden, ring still requested** | 79.6 % / 105.1 % | the *same* `60.0 fps`, `0.02 ms`, `compose passes 1.00`, `canvas copies 1.00`, `0 consumers` |
| new idle, **ring withdrawn** | **0.0 %** | — |
| new encode, pane up / pane hidden | 13.0 % / 12.6 % | `videoencode 11.8 %` / `11.9 %` |

Two facts follow, and they bound U1:

1. The 79.6 % is **engine-side and invisible to the engine's own instrumentation**: identical
   `compose`/`copies`/`0.02 ms` counters at 13× the 3D. Structurally, the only difference from the
   6.1 % state is that no consumer holds the ring — the shell takes its lease in
   `ui-qt/TextureItem.cpp:412-440` and closes it in `afterFrameEnd`, `:937-944`, so a pane that stops
   painting leaves the last lease open. That is the engine-side finding of this run; withdrawing the
   ring → 0.0 %. It is also why rule 4 in §4 is load-bearing for U1.
2. The Qt scene graph is **not** the spike. The present path's whole cost is visible in the encode
   pair: 13.0 − 12.6 = **0.4 pp** (same engine work, the only difference is whether the preview pane
   repaints). So the pane's repaint is worth ≈ 4 ms of GPU per second, out of the 61 ms/s that the
   6.1 % represents.

**Consequence:** U1's ceiling is **≈ 0.4–0.6 pp of the 6.1 %** (arithmetic in §3). It is a pacing and
"idle stays idle" fix, not the answer to the idle cost — the remaining ~5.5 pp is the engine's ring
publish for a live preview (`canvas copies 1.00` on a 1920×1080 BGRA ring at 60 fps, plus the
per-frame `ts resolves/reads 1.00` that the stats instrumentation adds), and that has to be attacked
engine-side.

---

## 1. Q1 — exactly what makes the window swap at ~130/s, and its rate cap

**One site, one timer, one request:** nothing else in the tree asks the *window* to repaint
(grep for `->update()`/`update();` over `ui-qt/*.cpp` returns six sites, all in `TextureItem`).

| | |
|---|---|
| call | `w->update();` — `ui-qt/TextureItem.cpp:841`, inside `TextureItem::onTick()` |
| driver | `QTimer m_tick`, `setInterval(16)`, `Qt::PreciseTimer` — `ui-qt/TextureItem.cpp:674-676` |
| started | `:728` (queued one turn after `setEngineProducer`, the KDDW-reparent fix) and `:759` (`setProducer`) |
| **rate cap** | **62.5 requests/s** (16 ms). Not vsync, not the producer, not the display: the timer *is* the cap |
| second call in the same slot | `update()` on the item at `:835` (when `serial != m_lastSerial \|\| engineLive`, `:826-836`) — same tick, coalesced into the same window request |
| visibility gate | `onTick` returns at `:815-822` unless the window is visible, the item is effectively visible and the window is not minimized/hidden — this is also what pauses the local producer (`:819`) |

Everything else that could look like a repaint driver is not one:

* `VideoProducer::frameReady` is **emitted and never connected** (`ui-qt/videoproducer.cpp:486`,
  declared `ui-qt/videoproducer.h:77`, zero `connect`s in the tree).
* `Main.qml:1128-1131` `onFrameSwapped { root.framesThisSecond += 1 }` is a **readout**, not a
  driver: `framesThisSecond` is only read by the 1 s timer at `:1138-1139`, and `measuredFps`
  changes two `Text`s once a second.
* `TextureItem::mappingText` / `hasFrame` are bound to nothing in QML (grep: `mappingText` appears
  only for `browserBridge`), so `updateMappingText()` (`:846-879`, called every tick at `:843`)
  costs a `QString` build and never repaints.
* `PreviewController::m_trackTimer` is another 16 ms `PreciseTimer` (`ui-qt/previewcontroller.cpp:80-85`,
  started `:163`) but its body returns at `:239-248` while the native fallback is disabled — it never
  touches the scene graph in this state.
* No QML animation runs in this state: `FerrousEmptyState.qml:70-78` (the only `Animation.Infinite`
  that would drive a per-vsync repaint) is gated `running: root.busy && !Theme.reduceMotion`, the
  runs log `reduce motion: on`, and `PreviewPanel.qml:155-165` does not set `busy`. All other
  animations are `Behavior`s with `Theme.animMs == 0`.

**So the code accounts for 62.5 presents/s, and the observed ~130/s is ~2 presents per request.** The
extra one is not another timer — it is inside the render/present path (Qt's threaded loop servicing a
second frame per request, or a swap that is not blocking on vsync). That matters for the saving and
is settled in one run (§3, measurement M1): `QSG_RENDER_TIMING=1` prints `render / sync / swap /
total` per frame, so `onTick` count = 62.5 with 130 frames/s means the doubling is in the present
path, while `onTick` ≈ 130 means the timer is not what it looks like.

**U1 removes requests either way**, so the design does not depend on the answer — but the *size* of
the win does (see §3).

---

## 2. Q2 — what a conditional tick has to key on, and what the first paint must not depend on

### The producer-side signal per path

| Path | "a new frame exists" | Where | Why not something else |
|---|---|---|---|
| **local gradient** | `VideoProducer::frames()` — increments once per **drawn** frame | `ui-qt/videoproducer.h:64`, bumped `ui-qt/videoproducer.cpp:617` | `frameSerial()` is `m_generation` (`videoproducer.h:63`), bumped only in `publishTexture` (`videoproducer.cpp:470`) — i.e. the **texture generation**, which moves on create/resize, not per frame. It is the right key for "re-import" (`TextureItem.cpp:1042`), the wrong key for "repaint". |
| **engine shared ring** | **there is none readable before a paint.** `EnginePreviewSource::serial()` is refreshed *from `preview.serial` inside `updatePaintNode`* | set at `ui-qt/TextureItem.cpp:1013` (`m_engineSource->noteFrame(...)`), stored `ui-qt/enginepreviewsource.cpp:475` | Locking the tick on `serial()` would compare against a value that only advances when we already painted — the latch the code warns about at `TextureItem.cpp:828-831`. |

Because the ring has no pre-paint counter, the engine path must **self-clock on the serial the last
paint actually received**: remember it, and treat "same serial as last paint" as "nothing new".
That is safe in both directions and needs no new ABI, no probe lease (a probe
`previewSharedAcquire`/`Release` from the GUI thread — the pattern in
`enginepreviewsource.cpp:152-160` — can race the render thread's lease on the same slot and tear a
frame; `tryReopenGeneration` only gets away with it because nothing is being drawn during recovery).

### What the first paint must NOT depend on (the deadlock list)

All of these are written **inside** `updatePaintNode`, so gating a repaint on them is a latch that
never opens:

| Value | Set at | Consequence of gating on it |
|---|---|---|
| `EnginePreviewSource::serial()` | `TextureItem.cpp:1013` → `enginepreviewsource.cpp:475` | never advances before the first paint |
| `EnginePreviewSource::active()` | `enginepreviewsource.cpp:49-59` (needs `serial != 0`) | false forever → 0 fps |
| `TextureNode::engineFresh()` | `TextureItem.cpp:172-176` (`noteEngineFrame`, `:1012`) | never true |
| `TextureItem::m_hasFrame` | `setHasFrame(true)` at `:1018` | stays false |
| the engine's own `shared_target_held` | needs a lease, which needs a paint | the same latch `docs/archive/wip/EMPTY-SHELL-FIX.md:92-99` rejected |

`docs/archive/wip/EMPTY-SHELL-FIX.md:401-407` (F3) already states the rule: **do not gate on
`m_engineSource->active()`; the first paint is what creates the lease.**

---

## 3. Q3 — smallest safe implementation, expected saving, and the one measurement

### Sketch (one file pair, no QML change, no ABI change)

`ui-qt/TextureItem.h` (next to `m_lastSerial`, `:72`):

```cpp
quint64 m_lastFresh = 0;   // last serial the sink actually consumed
qint64  m_lastRequestMs = 0;   // when the window was last asked to repaint
```

`ui-qt/TextureItem.cpp`, replacing the two `update()` calls in `onTick` (`:826-843`):

```cpp
    // What "a new frame" means differs per path, and the engine keeps priority
    // exactly as the current code does (:826-827):
    //   engine - serial() is what the last paint received (noteFrame, :1013), so
    //            it is the "the ring gave us something new" signal;
    //   local  - frames() counts drawn frames (videoproducer.cpp:617), whereas
    //            frameSerial() is the texture generation and only moves on a
    //            recreate (videoproducer.cpp:470).
    // Reading either is safe before the first paint because both keep-alives
    // below still paint.
    const quint64 fresh = m_engineSource ? m_engineSource->serial()
                                         : (m_producer ? m_producer->frames() : 0);
    const bool isNew = fresh != m_lastFresh;
    if (isNew)
        m_lastFresh = fresh;

    // Paint on a new frame, plus two keep-alives that must not be conditional:
    //   * the first paint (m_hasFrame is only set in updatePaintNode, :1018);
    //   * anything the engine can stall on — a withdrawn ring, a GPU reset, a
    //     generation change: no new serial arrives while that lasts. 250 ms is
    //     15x the 16.7 ms publish period (~4 Hz) and 1/16 of the 4 s stall
    //     watchdog (enginepreviewsource.cpp:368), so a recovery is never noticed
    //     later than the watchdog that would otherwise re-request the ring.
    const bool firstPaint = !m_hasFrame;
    const bool keepAlive = (steadyNowMs() - m_lastRequestMs) >= 250;
    if (isNew || firstPaint || keepAlive) {
        update();
        w->update();
        m_lastRequestMs = steadyNowMs();
    }
    updateMappingText();                           // unchanged (:843)
```

Properties of this shape:

* **steady state paints once per published frame** — 60/s for the engine ring, 60/s for the local
  gradient — instead of 62.5 requests/s *and* instead of however many presents the render loop makes
  of each request.
* **cannot freeze**: the first paint is unconditional, and the 4 Hz floor keeps `updatePaintNode`
  running through a stalled ring, a GPU-reset recovery (`enginepreviewsource.cpp:191-201` allows 30 s
  of `E_AGAIN`), a generation change, or a `hasFrame` that never latched.
* **does not touch the lease protocol**: `beginEngineFrame` / `afterFrameEnd` stay where they are
  (`:1011`, `:937-944`), and `beginEngineFrame`'s safety net (`:416-417`) still closes a lease whose
  `afterFrameEnd` was skipped. Do not move the release out of `afterFrameEnd` "to be safe" — the
  79.6 % state is what an abandoned lease costs.
* **no new thread-safety surface**: `frames()`/`serial()` are atomics already read by `onTick`
  (`:826-827`).
* **one line for tab return**: set `m_lastRequestMs = 0` when the item becomes visible again
  (`QQuickItem::visibleChanged`) or when `paneVisible` re-enables the ring, so the first tick after a
  tab switch paints at once instead of waiting out the 250 ms floor.

### Arithmetic — what the presents cost, at 60 vs 130 Hz on a 1456×899 window

Throughput constant from the engine's own measured pass: `GPU per pass: main canvas 0.02 ms` for
1920×1080 (2.074 Mpx) ⇒ **≈ 104 Gpx/s** for this class of full-surface work.

Per present with the preview visible (1456×899 = 1.309 Mpx):

| pass | Mpx |
|---|---|
| window background/clear | 1.309 |
| item tree (toolbar, dock chrome, panels — ≈ one window area of quads) | 1.309 |
| preview texture composite (814×482; draws straight into the window, no layer/mask since C3) | 0.392 |
| present/DWM read of the backbuffer | 1.309 |
| **total** | **≈ 4.3 Mpx ⇒ 0.042 ms** |

Before C3, that row covered four steps — the layer FBO render, the `MultiEffect` mask read+write,
the `layer.smooth` resample and the composite — totalling 1.568 Mpx; the 2026-12-05 table counted
≈5.5 Mpx and 0.053 ms. The remaining 0.392 Mpx is the composite alone, which every path still pays.

Add the present/queue overhead and compare with the measured floor: the shell at ~130 presents/s
reads 1.0–1.2 % 3D (`docs/archive/PERFORMANCE.md:30`, `EMPTY-SHELL-FIX.md:108`) ⇒
`11 ms/s ÷ 130 = 0.085 ms per present`, which bracketed the old 0.053 ms fill model (the model is
0.042 ms after C3). Use **0.085 ms** — that pair was measured with the mask still in place, so it is
now a conservative upper bound; re-measuring the pair on the C3 build is owed.

| presents/s | GPU-busy per second | 3D share |
|---|---|---|
| 130 | 130 × 0.085 = **11.0 ms/s** | **1.10 pp** |
| 62.5 (timer) | 5.3 ms/s | 0.53 pp |
| 60 (one per published frame) | 5.1 ms/s | 0.51 pp |
| **saving 130 → 60** | **5.9 ms/s** | **≈ 0.59 pp** |

Per-frame in the units the question asks for: **0.085 ms per present**, 0.085 ms/frame at 60 Hz and
the same 0.085 ms/frame at 130 Hz — the difference is purely how many of them happen per second
(11.0 ms/s vs 5.1 ms/s).

Cross-check against the only in-hand before/after pair: the encode rows `13.0 % → 12.6 %` = **0.4 pp**
for removing the pane's repaints entirely. So the honest expectation is **0.4–0.6 pp: 6.1 % →
5.5–5.7 %**, i.e. 7–10 % of the idle-pane cost. C3 removed the layer/mask from that per-present
cost after this pair was measured, so a U1 run on the C3 build may land at the lower end of the
range; M1 is still the run that settles it. If M1 shows the 130/s is really two presents per
request and both are inseparable from one request, the win halves to ~0.3 pp; if it shows the timer
is already only 62.5 requests and the extra frames are unavoidable, the win is ~0.05 pp (noise) and
U1 is justified by "idle stays idle" rather than by the counter.

### The one measurement that proves it

**M1 — same state, before/after, 60 s each.** State = matrix row 1 exactly: `new idle, pane up`,
layout open (10 docks), no record/stream, preview on the engine shared path.

```powershell
$env:QT_ASSUME_STDERR_HAS_CONSOLE = "1"
$env:QSG_RENDER_TIMING = "1"            # per-frame render/sync/swap/total -> the real present rate
# launch the shell, wait 10 s to settle, then for 60 s:
pwsh -File tools/gpu-watch.ps1 -ProcessId <pid> -Seconds 60 -Interval 1
```

Read in the same window:

| Signal | Before | Pass condition |
|---|---|---|
| presents/s (`QSG_RENDER_TIMING` frame count, or the toolbar `measuredFps` chip) | ~130 | **≤ 62** (one per published frame) |
| `ferrous3d` avg (`gpu-watch`) | 6.1 % | **≤ 5.7 %**, and ≥ 5.4 % (i.e. it did not "fix" it by dropping frames) |
| `[shared-preview-stats] … fps=` / `frames=` | ~60 / rising | unchanged: **frames must keep rising at 60/s** |
| `[texture] consumer AcquireSync(1) timed out` | 0 | **0** |
| `[engine-preview] shared ring stalled` | absent | **absent** |

The last three are the freeze guard: a conditional tick that "saves GPU" by starving the ring shows
up as a flat `frames=` or a re-requested ring within the first minute. Also keep the GPU pass
timestamps on for the comparison — the run turns them off when the Stats/Performance docks close
(`Main.qml:517-521` → `ui-qt/statsbridge.cpp:912-926` → `applyGpuTimestampRequest`, `:1430-1449`),
which is why most `perf:` lines read `GPU per pass: not measured`.

**Is U1 safe to implement without a deadlock? Yes**, with the four rules the sketch encodes:
first paint unconditional; key on `frames()` (local) and the last *consumed* serial (engine), never
on `active()`/`engineFresh()`/`hasFrame`; a 250 ms keep-alive floor while the ring is enabled; and
the lease still opened in `beginEngineFrame` and closed in `afterFrameEnd` (with `:416-417` as the
net). The failure mode to avoid is not a deadlock but a **freeze**: a tick that stops painting while
a lease is open reproduces the 79.6 % spin.

---

## 4. Q4 — traps

1. **Tab switch** (non-current KDDW tab, `visible: false` via the StackLayout): `onTick` already
   returns at `:815-822` *before* the new conditional block, and `paneVisible` (`Main.qml:494-502`)
   withdraws the ring. Keep the visibility return **first** — otherwise a hidden pane keeps calling
   `previewSharedAcquire` against a withdrawn ring every tick (and, worse, `setPaused` at `:819` is
   what stops the local gradient, so removing the tick instead of making it conditional would leave
   the gradient drawing at 60 Hz forever).
2. **Dock/undock**: KDDW re-parents the guest into a floating `QQuickWindow`. `updatePaintNode`
   detects `node->window() != w` and rebuilds the wrapper (`:899-903`); the *old* node's destructor
   runs `clear(false)` → `releasePendingLease()` (`:519-536`), which is what keeps a float from
   abandoning a lease. Safety for U1: `windowChanged` (`:683`), `setProducer` (`:761`) and
   `geometryChange` (`:778`) all call `update()` unconditionally — **do not make those conditional**,
   they are the only paint the new window gets until the producer publishes.
3. **Window resize / expose**: `geometryChange` requests a paint and re-sizes the producer
   (`:773-780`); a resize also recreates the local texture (`videoproducer.cpp:528-541`), which bumps
   `m_generation` and therefore `frameSerial()` — so a resize still triggers a re-import through
   `:1042`. Restore from `Minimized` has no producer event: the 4 Hz floor (or one explicit
   `m_needFirstPaint = true` on `visibilityChanged`) is what repaints it; without either, the window
   stays black until the next published frame.
4. **Device loss**: `noteGpuState` → `m_recovering`, generation changes, `previewSharedAcquire`
   returns `E_AGAIN` for up to 30 s (`enginepreviewsource.cpp:191-201`). While recovering no new
   serial arrives, so the engine path falls to the 4 Hz floor; `engineFresh(5000)` (`TextureItem.cpp:970`)
   keeps the last texture on screen and the banner is QML-driven at 4 Hz (`Main.qml:1394-1443`). No
   freeze, but the floor must be there — without it the recovery would never be noticed.
5. **Native fallback**: `nativeFallback` makes `textureLayer` invisible (`PreviewPanel.qml:111`), so
   the item stops painting and the child-HWND renderer presents on its own
   (`ui-qt/d3drenderer.cpp:405`, `Present(1,0)` with an occluded-sleep at `:410-412`). U1 must leave
   the tick running (it is what pauses/resumes the local producer); it simply finds nothing to paint.
6. **A lease must never outlive the tick's willingness to paint** — the 79.6 % row of §0 is the cost
   of getting this wrong, and it is the one mistake U1 can make that is *worse* than the status quo.

---

## Appendix — facts kept from the 95 % audit (still true, still useful)

**Repaint call-site inventory** (only `TextureItem` reaches the window): `:841` `w->update()` (62.5 Hz,
the driver above), `:835` item update, `:683` `windowChanged`, `:729` arming, `:761` `setProducer`,
`:778` `geometryChange`. 250 ms stats ticks at `sharedpreviewcontroller.cpp:37-39` and
`enginepreviewsource.cpp:39-41` (4 Hz, property changes only). `Main.qml` timers: 1 s
`:1133-1152`, 3 s `:1791-1804`, 400 ms `:166-171`, 60 ms one-shot `:1845-1866`. Verify-only:
`:8108`, `:8150`, `:8203`. The single unbounded cadence in the tree is the empty-state
`RotationAnimator` (`FerrousEmptyState.qml:70-78`, per-vsync while `busy && !reduceMotion`) — off in
these runs.

**What `updatePaintNode` does per call** (`TextureItem.cpp:890-1102`): node + render-hook wiring once
per window (`:899-921`, `:924-954`); engine path cached per `(generation, slot)` — `ensureEngineSlot`
fast path `:357-363`, `createFrom` only for a new slot/generation (`:389` → `makeRhiTexture` `:40-41`),
`beginEngineFrame` just re-points the wrapper (`:428-431`); local path re-imports only when
`frameSerial()` (the texture generation) changes (`:1042`, `adoptLocal` `:182-245` — it does create a
fresh `QSGTexture` and `delete` the previous wrapper at `:225-230`; that delete-while-sampled is a
real hazard worth its own ticket, but it fires on recreate, not per frame). **No pixels are ever
uploaded** — there is no `QImage`, no `setTextureFromImage`; both paths are zero-copy imports.

**Vsync**: nothing in the tree sets a swap interval (no `QSurfaceFormat`/`setSwapInterval`/
`requestedFormat` anywhere; the only renderer setup is `QQuickWindow::setGraphicsApi(Direct3D11)` at
`ui-qt/main.cpp:151`). The window is a top-level, exposed, opaque `ApplicationWindow`
(`Main.qml:35-48`), so the "unexposed / zero-size / child / offscreen" escapes do not apply; the
~130 < 240 Hz reading confirms presenta are paced, not spinning.

**The 814×482 item with an empty dock area**: it was the real `previewArea` inside the Preview dock
(`PreviewPanel.qml:83-93`, size rule `:86-88` — 482 × 16/9 = 857, hence the log's
`QSize(857, 482)` first and `814×482` when width-limited), painting while `restoreOnStartup()` had
not yet replaced the tree; after `[layout] restored … version 24` it went effectively invisible and
stopped (`[texture]` silent, `[shared-preview-stats] frames` frozen, local producer paused via
`TextureItem.cpp:819`). A hidden-but-attached `TextureItem` does **not** paint: a `QQuickItem` whose
effective visibility is false produces no scene-graph node, and `onTick` returns before both
`update()` and `w->update()`.
