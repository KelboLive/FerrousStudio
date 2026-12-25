# AUDIT — preview consumer path (ui-qt)

**Scope:** everything between the engine's shared D3D12 textures and the screen for the horizontal
(program) and vertical previews: `textureitem.cpp/.h`, `enginepreviewsource.cpp`,
`sharedpreviewcontroller.cpp`, `studiobridge.cpp` (+`StudioTextureItem`),
`verticalpreviewcontroller.cpp` (+`VerticalTextureItem`), the preview half of
`projectorwindow.cpp`, the `--verify` hints in `main.cpp`, and `PreviewPanel.qml` /
`VerticalPanel.qml` / `CanvasEditor.qml`.

**Not in scope:** `crates/` (engine side), `ferrous-link`, the egui shell, the native child-HWND
preview (`previewcontroller.cpp`, disabled at startup).

**Method:** read-only static audit of branch `ui/modern-shell` at `47884ad` (2026-12-07 08:21).
Nothing was built or run; every number below is either quoted from a measurement already in
`docs/` (marked **measured**) or an expectation with a scenario attached (marked **expected**).
Line numbers are against the working tree as it stands, including uncommitted edits.

**Metric vocabulary** follows the brief: preview FPS, UI-thread %, GPU copy/3D %, latency,
texture imports/s, memory, resize time, idle cost.

---

## Ranked candidates

### C1 — Every painted preview frame binds a new `QSGTexture`, which schedules a second full-window composite

- **Metric:** UI presents/s (GPU 3D %, UI thread %). **Measured:** 126-129 presents/s against
  63 painted frames/s; removing the bind drops to 65-68 (`docs/archive/wip/ui-tail/QSG-DOUBLE-PRESENT.md:14-24`,
  `docs/GPU-BUDGET.md:161-190`). Cost of the extra composite: 2.3 % mean GPU on a static desktop,
  12-17 % while recording (`QSG-DOUBLE-PRESENT.md:50-52`).
- **Where the cost is:** the engine ring hands a different slot texture every frame, so the
  pointer guard never matches and `setTexture()` runs per frame:
  `ui-qt/textureitem.cpp:505-512` (`beginEngineFrame`, `if (texture() != slot->qsg) setTexture(slot->qsg)`),
  `ui-qt/textureitem.cpp:296-304` (`adoptLocal`), `ui-qt/studiobridge.cpp:863-866`,
  `ui-qt/verticalpreviewcontroller.cpp:793-796`, `ui-qt/projectorwindow.cpp:1469-1473`.
  `QSGSimpleTextureNode::setTexture` marks the node `DirtyMaterial`, and these calls run from
  `updatePaintNode` (`ui-qt/textureitem.cpp:1046-1116`) — i.e. the mark lands after the frame's
  draw state was gathered, so it is not consumed by the frame that carried it and Qt schedules one
  more. The measured drop (126 → 65 presents with the two binds removed) is the proof; the exact
  phase is the best-fit explanation, so the fix must be verified by the same counter, not by
  reasoning.
  **Doc drift worth fixing while here:** `QSG-DOUBLE-PRESENT.md:28-31` says the bind happens in
  `beforeRendering`; there is no `setTexture` on that path any more (`acquireForRender` returns
  early for `Kind::Engine`, `textureitem.cpp:321-345`). The next person to fix this will go to the
  wrong place if the doc is not corrected.
- **Direction / size / risk:** ≈ −50 % window presents, one fewer full-window composite per preview
  frame (−2.3 pp GPU static desktop, up to −17 pp under recording by the existing measurement).
  Fix options are already enumerated in the doc: acquire the next slot at `afterFrameEnd` so the
  mark lands before the next sync (option 1), or replace the node with a custom
  `QSGGeometryNode`/`QSGMaterial` that swaps the sampled texture without `markDirty` (option 2).
  Risk: medium — both touch the lease lifetime. **Must not** change pixels (same BGRA8 texture,
  same rect, same filtering); must not move the fence `Wait` to the GUI thread; must survive
  dock float/undock and a compositor rebuild (generation change).
- **Measure:** scenario = Preview dock open, Vertical/Studio closed, moving content (`--bench`).
  `--bench` prints `[qml] compositor fps` once a second (`ui-qt/Main.qml:1451-1475`) and
  `[shared-preview-stats] … fps=` prints the engine's publication rate
  (`sharedpreviewcontroller.cpp:499-509`). Baseline: compositor fps ≈ 2 × ring fps. Acceptance:
  compositor fps ≤ 1.15 × program ring fps, `pipeline-budget` PASS, `--verify-smoke` preview block
  green. Falsifier: if presents stay ≈ 2 × paints after the bind is moved, the second present is
  not the bind and the counter must be instrumented again (the temporary `frameSwapped` counter
  from the doc is the tool).
- **Class:** throughput (UI/GPU).

---

### C2 — The preview repaint loop runs at 60 Hz regardless of the ring's rate, and the serial gate that would stop it is dead code

- **Metric:** preview FPS vs UI paints, UI thread %, GPU 3D %, idle cost of a static scene.
- **Where the cost is:** `ui-qt/textureitem.cpp:907-919`:
  ```cpp
  const quint64 serial = m_engineSource ? m_engineSource->serial() : m_producer->frameSerial();
  const bool engineLive = m_engineSource && m_engineSource->enabled();
  if (serial != m_lastSerial || engineLive)
      m_lastSerial = serial;          // <- assigned, never compared again
  requestPreviewFrame(this);          // <- unconditional, every 16 ms
  ```
  `m_lastSerial` is written here and at `:836` and read nowhere else (`textureitem.h:82`), so the
  condition has no effect. Every visible preview item therefore asks for a full window frame every
  16 ms even when the engine published nothing. The 16 ms tick (62.5 Hz) is also faster than both
  targets it drives: the studio/vertical rings are capped at 30 fps by default
  (`enginebridge.cpp:5283-5291`, and the plan's "30 fps / one-consumer defaults" at
  `studiobridge.cpp:445-448`), and the program ring at 60. A static scene is worse: the vertical
  compose is skipped by damage tracking (`docs/GPU-BUDGET.md:100`), so the ring either publishes
  nothing or republishes an unchanged frame — either way the dock still repaints the whole window
  62.5 times a second for a picture that did not change.
  Same shape in the two other items: `studiobridge.cpp:1074-1076` + `:1144`,
  `verticalpreviewcontroller.cpp:1007-1009` + `:1081`. The projector already does it right
  (per-window cadence + a `m_gateMs` gate, `projectorwindow.cpp:1905-1930`) and is the pattern to
  copy.
- **Direction / size / risk:** −50 % paints/presents for the 30 fps panes and all of the redundant
  paints on a static scene; on the program pane ≈ −2.5 paints/s (62.5 vs 60). Expected: with only
  the Vertical dock open, compositor fps falls from ~90 to ~60 (30 paints + 30 C1 presents) and to
  ~30 once C1 also lands; with a static vertical canvas, from ~62 to ~30. Risk: low-medium — the
  comment at `:909-912` is right that the poll must keep going while the
  ring is *not* delivering, or a stalled ring never recovers (the acquire loop is what re-opens a
  generation). Keep a ~4 Hz heartbeat whenever `!active()` / `!live()`, and the item cadence at the
  target's own `max_fps`. **Trap:** the gate is only valid for the engine path. The local gradient
  producer's `frameSerial()` is its *publish* generation, which does not change per frame
  (`videoproducer.cpp:470`, `:601-604`) because it redraws the same texture in place — gating the
  local path on it would freeze the fallback. Pixels unchanged. Must re-run the GPU-reset verify
  cases (`Main.qml:6076-6180`) and the vertical-stall case.
- **Measure:** `ui-qt/build/ferrous_qt.exe --bench --show-panel vertical` → `[qml] compositor fps`
  vs `[vertical-preview] live … fps` (`verticalpreviewcontroller.cpp:395-402`). Acceptance: paints
  ≤ 1.15 × ring fps — i.e. compositor fps ≤ 2.1 × ring fps while C1 is still unfixed (each paint
  still double-presents), ≤ 1.15 × once C1 lands — and a stall injected on the current build (GPU
  reset verify) still recovers within 5 s. Falsifier: if painting below 60 Hz makes the picture
  visibly stutter at 60 fps program rate, the gate is wrong (it then has to be
  cadence-per-target, not serial-only).
- **Class:** throughput (UI) + idle.

**Status 2026-12-07 (C1 and C2 landed together, attempt 3):** the pane now holds two leases on the
programme ring (`EngineBridge::ringConsumersFor`: pane 2, projectors add their count, clamp 4, a join
never lowers), prefetches the next slot in `afterFrameEnd`, and paces the driver at the ring's
measured fps. Measured `--bench`: **compositor 95–98 → 35–37 fps** at a 30 fps ring (95–98 was 3.2×),
`asks 31–32 = paints 31–32` against 29–31 ring frames/s, presents per paint **2.0 → 1.16**, ring
advancing, no stall, `leaseMs 1–34`, engine line `consumer 0 / 2`. With the mixer dock hidden the
window tracks the ring ~1:1 (26–35 vs 27–31), so the remaining frames are other UI repaints. Measurement
detail and the attempt-1/2 post-mortems: `PREVIEW-CADENCE-ATTEMPT.md`.

---

### C3 — The program picture is composited through an offscreen layer with a mask, once per present

- **Metric:** GPU 3D % / one full-preview offscreen pass + one mask pass per present.
- **Where the cost is:** `ui-qt/PreviewPanel.qml:598-607` (`Item { layer.enabled: visible;
  layer.effect: MultiEffect { maskEnabled: true … } }`) and the mask source at `:646-653`
  (`Rectangle { layer.enabled: true }`). `layer.enabled` renders the whole texture layer into an
  FBO every time its content changes — which is every preview frame — and `maskEnabled` adds a
  mask lookup over the full preview rect. With C1 this is paid twice per engine frame. Already
  classified in `docs/GPU-BUDGET.md:68` as "U14 Qt preview mask removal | Removes a full-preview
  shader pass".
- **Direction / size / risk:** −1 (or −2 with C1) full-preview offscreen passes per frame; expected
  a few pp of 3D at 1440p, to be measured. Risk: **changes pixels** — the rounded corners are the
  mask's only job. The safe variant keeps `Rectangle.radius` + `clip: true` on `previewArea`
  (already set, `:579-583`) and drops the layer, but `clip` on a Rectangle clips to the rect, not
  the rounded path, so the corners would square off. Needs a product decision
  (`GPU-BUDGET.md:155-157`: a GPU-busier change is not an optimisation, but this one is
  GPU-cheaper; a pixel change needs a screenshot + SSIM on the corner tiles). DPI: the radius is
  `Theme.radiusControl` (DPI-scaled), so any replacement must keep the same scaled radius — check
  one capture at 100 % and one at 150 %.
- **Measure:** `pwsh -File tools/gpu-probe.ps1 -ExePath "ui-qt\build\ferrous_qt.exe" -Launch`
  (per-phase 3D time), plus a `--screenshot` before/after diff of `previewArea` corners
  (`--screenshot <png> --screenshot-after 6000`). Acceptance: 3D falls, the corner SSIM stays
  ≥ 0.99 on the interior and the only diff is the 4 corner tiles. Falsifier: if 3D does not fall,
  the layer is not the cost and the mask item stays.
- **Class:** throughput (GPU).
- **Landed (2026-12-07, `ui-qt/PreviewPanel.qml` only):** offscreen layer + mask removed. `TextureItem`
  now draws straight into the window, and a single `Shape` (`QtQuick.Shapes`, one `ShapePath`, the
  four corner slivers as `PathSvg` subpaths) paints the area outside the rounded rect on top of the
  picture. Radius is `previewArea.radius` = `Theme.radiusControl` (DPI-scaled `Theme.radiusSm`,
  clamped to half the smaller side); fill is `previewArea.color` = `Theme.bg` (opaque, not glassy —
  this pane paints it behind the picture and the mask only ever revealed that fill);
  `antialiasing: true` to match the mask's filtered edge. Each sliver is a straight-corner polygon
  closed by the quarter arc (one subpath each) rather than the outer rect + rounded rect as two
  odd-even subpaths: those two would share their straight edges along all four sides of the
  picture, which risks a hairline seam over the video; the geometry is the same, not an
  approximation. Z-order: above `TextureItem`, below the guide layer, `CanvasEditor`, the PGM/scene
  labels, the fallback chip, the verify fixtures (`z: 20`) and the popup — the same place the
  masked picture occupied, so the mode-2 scrim still dims the corners. `previewArea`'s 1 px border
  is unchanged (it draws under its children; the sliver is outside the border's arc). Removed per
  present: one full-preview offscreen render, one mask lookup, the mask rectangle's own
  `layer.enabled: true` FBO, and the `layer.smooth` resample of the picture. Vertical canvas and
  native child paths untouched (their corners were never masked). `import QtQuick.Effects` stays in
  the file **only** because `windeployqt` staging, `installer/payload.files.iss` and the CI
  deploy-check require `Qt6QuickEffects.dll` by name; the packaging follow-up drops the import and
  those entries together (it is now an "unused import" to qmllint, Info severity).
  **Measurement:** `ui-qt\build\ferrous_qt.exe --bench` → `[qml] compositor fps` unchanged
  (~95-126; this candidate does not change the present count, C1 does); `gpu-probe` 3D mean down on
  the preview phase; `--screenshot` before/after compared as a 64x64 crop of each corner (only the
  corner tiles may differ); `pipeline-budget` PASS; `--verify` preview and canvas-edit blocks green.
  **Falsifier:** if 3D does not fall, the layer was not the cost and the mask item should not have
  been touched; if an interior crop differs beyond noise, the removed layer was not an identity
  round-trip (fractional `previewArea` origin + `layer.smooth`) and the change needs a pixel gate
  before it lands.

---

### C4 — A floating Vertical dock keeps the "vertical" ring requested while its texture is hidden

- **Metric:** GPU 3D % / engine vertical compose while floating.
- **Where the cost is:** `ui-qt/VerticalPanel.qml:445-450` hides the live texture when the dock
  floats (`visible: !root.dockFloating`), but the demand binding never learns about the float:
  `ui-qt/Main.qml:591-599` (`value: (verticalPanel.visible || …) && root.visible && …`). A floating
  KDDW panel reports `visible: true`, so `VerticalPreviewController::setPaneVisible(true)` keeps the
  target requested (`verticalpreviewcontroller.cpp:153-177`) for a picture nobody draws — the item's
  `onTick` bails on `isVisible()` (`:1068-1076`), so there is not even a repaint to show for it.
  The hide itself is a deliberate workaround for a crash, documented at
  `docs/archive/wip/ui-parity/HANDOFF.md:380-382` and `docs/archive/wip/ui-parity/FINISH-QUEUE.md:27-31`; the
  request leak was missed. **Measured cost of a requested vertical ring:**
  `docs/GPU-BUDGET.md:100` — static scene 8.8 % V-visible vs 8.8 % V-closed, animated 17.9 % vs
  9.4 % (−8.5 pp), dock hidden 0.0 %.
- **Direction / size / risk:** expected −8.5 pp GPU (animated) while the dock is floating, back to
  the "V closed" line. (The static scene measured no difference at all between V-visible and
  V-closed (`GPU-BUDGET.md:100`) because the compose is damage-skipped, so the static saving is
  limited to the ring's own publish/damage check.) Risk: none for pixels (nothing is drawn while
  floating today); one line in the demand binding (`&& !verticalPanel.dockFloating`), or
  `setEnabled(false)` from the float handler. It does *not* fix the crash that caused the hide, and
  must not be read as permission to re-enable the floating texture. Also note the dead term in the
  same expression: `previewPanel.pvwRingWanted` is a constant `false`
  (`PreviewPanel.qml:60-64`), so the wedge can never request the ring — fine, but the expression
  reads as if it could.
- **Measure:** `pwsh -File tools/vertical-cost.ps1 -Scene animated -Seconds 20` for the three
  reference states, then a float run:
  `ui-qt\build\ferrous_qt.exe --float-panel vertical --quit-after 40000` with
  `nvidia-smi --query-gpu=utilization.gpu --format=csv -l 1` sampling. Acceptance: the floating run
  is within ±0.5 pp of "V closed (H visible)". Falsifier: if the floating run already sits on the
  V-closed line, the ring is being withdrawn by another path and the candidate is void.
- **Class:** throughput (GPU) — cheap, one-line.

---

### C5 — Nothing goes idle when the window is covered by another window

- **Metric:** UI presents/s, GPU 3D %, engine ring publication while occluded (idle cost).
- **Where the cost is:** the visibility gate is only minimised/hidden/tab-inactive:
  `ui-qt/textureitem.cpp:895-903`, `ui-qt/studiobridge.cpp:1132-1140`,
  `ui-qt/verticalpreviewcontroller.cpp:1068-1076` (and the projectors' equivalents,
  `projectorwindow.cpp:1809-1816`). A fully covered window keeps its 16 ms driver, keeps acquiring
  slots, keeps the ring "held" (so the engine keeps composing and publishing) and keeps presenting
  into a swap chain the compositor may discard. The native path at least reacts to
  `DXGI_STATUS_OCCLUDED` (`ui-qt/d3drenderer.cpp:410-412`); the Qt path has no equivalent.
- **Direction / size / risk:** expected paints 62.5 → 0 and the ring withdrawn (or at least unheld)
  after the first occluded frame, i.e. the whole preview cost goes to the idle floor while another
  app is in front. Risk: low if the signal is right, but **the signal is the risk**: `isExposed()` on
  Windows is not a reliable "covered by another window" oracle, so this candidate must start by
  measuring whether it flips at all. If it does not, a `DWMWA_CLOAKED` / foreground-window check or
  a "no `frameSwapped` for N ms while the driver is asking" heuristic can do the job. Must not
  regress: restoring on expose, recovering a stalled ring while occluded, and the docked/floating
  visibility rules (they are separate and already correct).
- **Measure:** open the preview, then cover the window with Notepad for 60 s:
  `[qml] compositor fps` from a `--bench` run started before covering, `nvidia-smi` 3D %, and the
  `[shared-preview-stats] … fps` publication rate. Acceptance: ≤ 1 paint/s and 0 % app 3D while
  covered, back to the live numbers within 1 s of uncovering. Falsifier: if `isExposed()` stays
  true while covered, drop the candidate or find the real signal before writing code.
- **Class:** idle / throughput.

**Status 2026-12-07 (implemented, not built/measured — the owner holds the build):** exposure gating
landed on the shell side only. Nothing in the engine changed and no new lease protocol was added.

- **The signal.** `EngineBridge` now owns one monitor for the shell's main window
  (`enginebridge.cpp`, `adoptMainWindow`/`updateExposureState`/`eventFilter`): it adopts the root
  `QQuickWindow` when `main.cpp` calls `noteWindowShown()` (focused top-level, else the largest
  visible one), watches `QEvent::Expose/Show/Hide/WindowStateChange`, and exposes
  `previewExposed` + `previewExposureChanged(bool)`. It is Qt's real exposure state:
  `isVisible() && visibility() != Hidden/Minimized && isExposed()`. Before the window's first
  expose it does not gate (so a launch is not mistaken for an occlusion). Each projector window is
  independent of this signal and gates on its own window (`projectorwindow.cpp`).
- **Owner withdraw / re-request** (the existing recovery path, no new lease protocol):
  - Preview pane: `SharedPreviewController::setWindowExposed` ANDs the signal with the dock's own
    `paneVisible` (`paneShown()`), then runs the same `applyPaneState()` a show/hide runs:
    `EnginePreviewSource::setEnabled(false)` withdraws the `PreviewPaneRing` owner bit, pauses the
    local 60 Hz producer and turns the CPU preview off; on re-expose `setEnabled(true)` probes and
    re-enables the ring, which is byte-for-byte the "dock opened" path.
  - Multiview grid: `MultiviewTextureItem::shouldBeActive()` now also requires
    `EngineBridge::previewExposed()` and its own `window()->isExposed()`; false runs the existing
    `setActive(false)` (`previewSharedDisableMultiview`, tick stop), true runs `setActive(true)`
    (`ensureRing` join, tick start). **This is the only change to this file's gating predicate**
    (plus the `Expose` event filter that restarts it); the tier-(b) compose lane's geometry,
    acquire and node code is untouched.
  - Filters A/B: the A/B item's file is not in this lane, so `EngineBridge` moves the owner *it*
    owns: `previewSharedEnableFilterPreview` records the owner bit but defers the enable while
    `!previewExposed`, `withdrawFilterPreviewForOcclusion` disables the `preview` target, and
    `restoreFilterPreviewForExposure` re-enables it with the same 0x0/BGRA8/30 fps shape. The
    engine stops composing/publishing the comparison; the item's own 16 ms tick is still
    `FilterPreviewItem::shouldBeActive()`'s (out of this lane) and does not stop, so the window
    still repaints — see the limitation below.
  - Projector windows: `ProjectorOutputController::noteWindowExposed` (reported by
    `ProjectorTextureItem::onTick` from its own window) adds an `exposed` atomic beside `demand`;
    `demandSignal` is `demand && exposed`, so an occluded projector never acquires, and the ring is
    withdrawn only when no open projector window still demands it. Each projector keeps its own
    independence; the main window's signal never reaches them.
- **Ticks stop.** `TextureItem::syncActivity()` is the item's single request decision: the 16 ms
  tick exists only while the pane is on screen, then for a bounded `kOffScreenTailMs` (2.5 s) after
  the window goes away so an in-flight prefetch can still be closed by the abandoned-lease
  watchdog, and it is stopped as soon as nothing is outstanding. No painting, no frame request and
  no driver registration happens during that tail. A window `Expose` event (there is no
  `exposedChanged` signal) or `EngineBridge::previewExposureChanged(true)` restarts it;
  `MultiviewTextureItem` already stopped its tick through `setActive(false)`, and the new predicate
  is what reaches it.
- **`DwmGetWindowAttribute(DWMWA_CLOAKED)` is used.** `dwmapi` is already linked
  (`ui-qt/CMakeLists.txt:378`). It is queried from the 2 Hz exposure poll
  (`EngineBridge::m_exposureTimer`), and that poll runs **only while an owner has asked for a
  ring** (`updateExposurePollLocked`); when the last owner withdraws, the timer stops. The call is
  a user-mode read of a flag, ~microseconds, safe on the GUI thread, and the HWND already exists.
  It catches the DWM-hidden cases Qt does not report (another virtual desktop, a cloaked host); it
  does **not** catch another window merely covering this one.
- **Honest limitation.** *Coverage is not detectable.* On Windows a visible window that is fully
  behind another window still reports `isExposed() == true`, and DWM does not cloak it, so covering
  the shell with Notepad does not withdraw the ring — nothing here pretends it does. The gate is
  real for: minimise, hide/tray, `Show Desktop`-style hiding, monitor/DPI changes that hide the
  window, and DWM cloaking (virtual desktop) of the main window; a projector window's DWM-cloaked
  state is not separately polled (it follows its own Qt exposure state, checked at its tick).
  Also: a floated Preview pane or a floated Multiview
  dock follows the **main window's** exposure (the pane's request lives in the controller and the
  grid's predicate ANDs the shell signal), so covering the main window while the float stays
  visible withdraws the float's ring too, and a float window minimised on its own while the main
  window is exposed keeps the dock's request (the item still stops painting on its own window).
  That is the conservative, GPU-safe direction for the first case and a known hole for the second;
  both are recorded here rather than hidden. The filters A/B item's own tick is the other exception
  (above).
- **Evidence.** `FERROUS_OCCLUSION_LOG=1` (or `FERROUS_PERF_LOG=1`) enables:
  - `EngineBridge`, at 1 Hz while any ring owner is requested and on every transition:
    `[occlusion] exposed=0/1 cloaked=0/1 rings=preview,multiview filter=on|off ring=on|off action=withdraw|request`
    (`rings` names the program-ring owners; `ring` is whether the engine ring is currently
    enabled; the withdraw line is printed before the signal so it names the owners being
    withdrawn, the request line after it so it names the ones that came back). `occlusionReport()`
    is the same state on demand (Q_INVOKABLE, for a verify hook later).
  - `TextureItem`, on the pane's own transition only:
    `[occlusion] pane window exposed|not exposed | tick running|stopped | want 0/1 | ring requested|withdrawn`,
    and when the bounded off-screen tail ends (~2.5 s later) `[occlusion] pane tick stopped | window not exposed`.
  No periodic line runs when nothing is requesting.
- **Manual test (owner, no new harness):**
  1. `$env:FERROUS_OCCLUSION_LOG="1"; ui-qt\build\ferrous_qt.exe --bench` with the Preview dock
     open; confirm the steady line `[occlusion] exposed=1 cloaked=0 rings=preview ... action=request`
     once a second and `[shared-preview-stats] ... fps` following the program rate.
  2. Minimise the main window (or hide to tray, or switch to another virtual desktop). Expect
     `action=withdraw`, `[occlusion] pane window not exposed | tick running` (the bounded watchdog
     tail), then `[occlusion] pane tick stopped` ~2.5 s later, no further `[occlusion]` periodic
     line, and `[shared-preview-stats]` showing the paused path. The engine
     counters must stop: the `[shared-preview-stats] fps/frames`, the engine's preview/3D counters
     (`nvidia-smi` 3D %, `gpu-probe` preview phase) and the ring publication all go to the idle
     floor; a cover with Notepad is **not** a valid step (see limitation).
  3. Restore the window: expect `action=request` (one line), the pane's tick running, and the ring
     frame/fps counters back within ~1 s. Run the `--verify` GPU-reset (250-259) and preview blocks
     plus `pipeline-budget` once on the owner's build; this change is not yet measured.
- **Acceptance / falsifier (unchanged from the candidate):** painted frames ≤ 1/s and 0 % app 3D
  while minimised/hidden/cloaked, live numbers within 1 s of restore. Falsifier: if
  `isExposed()` stays true for the states above on this Windows build, the Qt half is void and only
  the DWM-cloaked poll remains; if the ring does not stop, the consumer that still holds an owner
  bit will be named by `rings=` in the withdraw line.

---

### C6 — Every acquired frame builds a `QString` and a `QByteArray` and takes the engine-wide mutex on the render thread

- **Metric:** render-thread acquire latency (p99), UI-thread interference, presents/s stability.
- **Where the cost is:** the studio and vertical consumers call
  `m_bridge->previewSharedAcquireTarget(QString::fromLatin1(kTargetName), out)` per painted frame
  (`ui-qt/studiobridge.cpp:607-615`, `ui-qt/verticalpreviewcontroller.cpp:532-540`). That string is
  then converted again with `target.toUtf8()` under `m_engineMutex`
  (`enginebridge.cpp:5307-5319`), and the matching release takes the same mutex again
  (`enginebridge.cpp:5253-5259`) — two heap allocations (the `QString` and its `QByteArray`) and two
  lock/unlock pairs per frame per target, on the scene-graph render thread. The same mutex is the
  one the GUI thread takes for `previewSharedSupported` / `previewSetConfig` /
  `studio_state_json` (`enginebridge.cpp:5096-5102`, `5221-5239`, `5331-5337`).
  `enginebridge.cpp:1826-1828` and `2847-2848` already state the rule ("that one is taken by the
  scene-graph render thread for every preview frame") — the per-frame string work is what makes the
  window long enough to matter.
- **Direction / size / risk:** removes the per-frame allocations and shortens the critical section
  to the FFI call itself; a cached `QByteArray` (or a `const char*` member) removes it entirely.
  Expected: sub-0.1 ms per frame, i.e. *latency insurance*, not a visible FPS win — this is the
  kind of change that only shows up as fewer dropped presents under GUI load. Risk: low; pixels
  unchanged. Do not remove the mutex around the handle (it guards `reset()` destroying the engine
  handle, `enginebridge.cpp:607-619`).
- **Measure:** temporary `QElapsedTimer` around the acquire/release pair, logged as p50/p99 once a
  second (like the presents counter that was removed), with `--verify`'s stats dock flooding the
  GUI thread; then again with the strings cached. Acceptance: p99 acquire ≤ 0.1 ms and no present
  gap > 20 ms during a 60 s run. Falsifier: if p99 is already < 0.05 ms, this is polish and should
  be ranked last.
- **Class:** throughput (latency) — small.

---

### C7 — Dock float/undock recreates the QSG wrapper and re-opens every texture and fence, and leaves the old node's lease behind

- **Metric:** resize/float churn (ms per float), open handles, presents/s after a float cycle.
- **Where the cost is:** `updatePaintNode` drops the node when the window changes
  (`ui-qt/textureitem.cpp:979-987`, `verticalpreviewcontroller.cpp:1097-1103`,
  `studiobridge.cpp:1160-1163`), so the next frame builds a new `TextureNode` and re-opens the
  texture + fence for every slot of the current generation (`textureitem.cpp:422-486`). The
  `beforeRendering`/`afterFrameEnd` connections are re-made on every `windowChanged`
  (`textureitem.cpp:759-765` + `:1008-1038`) and the old ones are never disconnected: the old
  window's pair stops matching `m_node->window()` and becomes a no-op, but a dock→float→dock cycle
  returns to a window that is still connected, so two pairs then fire per frame (each is guarded
  internally, so it is dispatch cost, not double work). The old node keeps `m_owner` and, if
  its `afterFrameEnd` never fires again (the old window stops rendering), keeps
  `m_engineLeaseHeld` until it is destroyed — a slot held in a scene graph nobody renders. Only
  `~TextureNode` cleans that up (`textureitem.cpp:194-208`, `:598-615`). Every cycle also logs
  4-6 `[texture]` lines (`:196`, `:207`, `:770`, `:984`, `:1197`, `:1202`).
- **Direction / size / risk:** one-time cost per float (texture+fence opens, new QSGTexture) plus
  a lease held for the lifetime of the old window. Expected: a 5-20 ms hitch on float and, in the
  worst case, one of the ring's three slots unavailable after a float/undock cycle (the engine's
  producer waits on a fence that is never signalled). Risk: medium — this is exactly the
  "airspace / reparenting" area that produced the two access violations already documented
  (`docs/archive/wip/ui-parity/HANDOFF.md:378-382`), so the change is about *bounding* it (disconnect and
  finish the lease when the node's window goes away), not about re-using the old wrapper across
  RHI devices. No pixel change.
- **Measure:** 10 × float/undock of the Preview dock, then compare the first `[texture] engine
  shared frame … slot` line and the `[shared-preview-stats] … fps` rate with the pre-float values;
  compare `Get-Process ferrous_qt | Select-Object WS,HandleCount` before/after (the native handle
  is closed after the open, so WS is the real signal and HandleCount is the control).
  Acceptance: fps unchanged after 10 cycles, no growth trend after the cycles, one lease release per
  cycle in the log. Falsifier: if fps/WS are already flat, the retention is theoretical and this
  drops to polish.
- **Class:** throughput (latency) + stability.

---

### C8 — The fallback path imports on every resize step and never trims its "retired" texture list

- **Metric:** resize time (hitch while dragging the dock edge), memory (COM objects / working set),
  texture imports per resize.
- **Where the cost is:** the local fallback is **not** per-frame — `updatePaintNode` returns early
  while the producer's serial is unchanged (`ui-qt/textureitem.cpp:1125-1127`) and the picture
  updates in place under the keyed mutex, which is why the gradient animates without a re-import.
  It *is* per **publish**, and a publish happens on every texture (re)creation
  (`videoproducer.cpp:470`, `:601-604`; one recreate per frame while the size is changing,
  `:525-541`). Each of those pays `QueryInterface(ID3D11Device1)`
  (`textureitem.cpp:1154-1155`), `OpenSharedResource1` + `CloseHandle` (`:1163-1166`), a fresh
  `QSGTexture`/`QRhiTexture` (`:268-304`), a `qInfo` line (`:1181-1184`) and — the defect —
  `m_retired.push_back({m_native, m_mutex})` with **no pop anywhere**: `m_retired` is only cleared by
  `reset()`/`clear()` (`:238`, `:697`, declared `:714`). A 10 s drag-resize therefore leaves
  hundreds of opened `ID3D11Texture2D` wrappers retained for the life of the node. The engine path
  ages its retired wrappers out after 8 frames (`:586-596`, `:630-639`); the local path has no
  equivalent, although only the last 1-2 natives can still be in flight.
- **Direction / size / risk:** bound `m_retired` to the frames actually in flight (2-3) and cache
  the `ID3D11Device1`/`Device5` query per node instead of per import. Expected: a smaller resize
  hitch (measure; the ops are tens of µs each) and flat memory after a long drag. Risk: low — the
  retirement must stay long enough for the GPU to finish sampling the previous native, and the
  keyed mutex protocol must not change (`textureitem.cpp:321-355`). Pixels unchanged.
- **Measure:** drag the Preview dock's edge for 10 s, then
  `Get-Process ferrous_qt | Select-Object WS,HandleCount` before/after and count `[texture]
  imported` lines in that window. Acceptance: WS returns to within 5 MB of the pre-drag value and
  imports ≤ 30 for a 10 s drag (from ~1/frame). Falsifier: if WS is already flat after the drag,
  only the log spam and the per-import `QueryInterface` remain — then this is polish, not a leak.
- **Class:** polish / memory.

---

### C9 — Four 250/500 ms timers, a 4 Hz log line and an unconditional `statsChanged` keep the GUI thread awake for every preview even when nothing is visible

- **Metric:** idle cost (CPU % / wakeups), UI thread %.
- **Where the cost is:**
  - `ui-qt/enginepreviewsource.cpp:38-41` (250 ms poll, started in the constructor, never stopped),
    `ui-qt/sharedpreviewcontroller.cpp:37-39` (250 ms, never stopped),
    `ui-qt/studiobridge.cpp:103-105` (500 ms, never stopped),
    `ui-qt/verticalpreviewcontroller.cpp:101-103` (250 ms, never stopped).
  - `SharedPreviewController::onStatsTick` formats and writes a `[shared-preview-stats]` line
    **every 250 ms unconditionally** — 4 lines/s, ~32 `arg` calls/s on the GUI thread
    (`sharedpreviewcontroller.cpp:499-509`) — and emits `statsChanged()` every tick even when
    nothing changed (`:510`), which re-evaluates every `sharedPreview.*` binding in
    `PreviewPanel.qml` (including the `Accessible.description` built with `qsTr(...).arg(...)`,
    `:587-593`, and the empty-state visibility at `:898-921`).
  - `EnginePreviewSource::poll` builds a 13-argument `m_detail` string and emits `statsChanged`
    every 250 ms (`enginepreviewsource.cpp:406-473`, `:403`); `StudioBridge` and
    `VerticalPreviewController` do the same at 2 Hz / 4 Hz (`studiobridge.cpp:573-605`, `:399-401`;
    `verticalpreviewcontroller.cpp:436-530`, `:412-413`).
  - `TextureItem::updateMappingText` builds a 7-argument diagnostic string at 1 Hz
    (`textureitem.cpp:921-963`) for a property no product QML reads (only `--verify` logs do).
  All of this runs with every preview pane closed.
- **Direction / size / risk:** expected: idle CPU from the bridge set down to near zero (each
  timer is trivial, but 14-16 wakeups/s × string building is measurable on a laptop power profile),
  and 4 fewer log lines/s. Risk: none — behaviour changes only by coalescing emits to real changes
  and stopping timers while `!paneVisible && !enginePath`. Watch: `applyCpuPreview` retries on the
  250 ms tick (`sharedpreviewcontroller.cpp:205-241`) and the stall re-request needs the same tick
  (`enginepreviewsource.cpp:366-387`), so the timer must keep running while a ring is *requested*,
  just not while everything is hidden.
- **Measure:** `$p=Get-Process ferrous_qt; $c=$p.CPU; Start-Sleep 30; ($p.CPU-$c)/30*100` with
  `--hide-panel preview --quit-after 40000`; count log lines/s. Acceptance: ≤ 0.5 % of one core and
  ≤ 1 log line/s at idle (measure the baseline first; the shape of the number matters more than the
  absolute). Falsifier: if the idle CPU delta is < 0.1 pp, this is polish only.
- **Class:** polish / idle.

---

### C10 — The canvas-editor model is rebuilt with an O(n²) ordering pass and one FFI call per source on every collection change

- **Metric:** UI thread % while editing, resize/collection latency, overlay update time.
- **Where the cost is:** `items: root.programCanvasItems()` (`ui-qt/PreviewPanel.qml:872`) is a
  binding over `engineBridge.sources` (NOTIFY `collectionChanged`); the function calls
  `sourceSizeTable()` (`:141-151`), `sourceDrawOrder()` (`:156-184`, nested loop over the list:
  O(n²)) and walks the parent chain per row (`:196-215`). Any collection change while the overlay is
  live also triggers `engineBridge.refreshSourceStates()` (`:497-503`), which does one
  `ferrous_source_info` FFI call per row on the GUI thread
  (`enginebridge.cpp:3681-3692` → `sourceStateFor`, one `m_sourceInfoFn` call each). A live canvas
  drag commits only at gesture end (good — `CanvasEditor.qml:93-95`, and there is no timer in that
  component), so this is not per-frame; it is per collection *event*, and a nudge/undo/route that
  fires several events per second pays it each time.
  Related, smaller: `root.programItems` at `:527` is not a property of `PreviewPanel` (it is
  `programCanvasItems()`), so that handler throws a `TypeError` (`undefined.length`) on every
  selection change instead of doing its "ask for missing sizes" check.
- **Direction / size / risk:** an O(n) ordering + a cached size table removes the quadratic part
  (n is small today — tens of sources — so this is future-proofing more than a win), and
  `refreshSourceStates()` can be coalesced to one call per event loop turn. Risk: low, but any
  change here can move overlay hit-testing, so it needs the canvas-edit verify cases
  (`Main.qml:8670-8730`, captures `canvas-edit-program.png` / `canvas-edit-vertical.png` at
  `:8712` and `:8730`). Pixels unchanged.
- **Measure:** with a 60-source scene, drag/resize a source in the program canvas and sample
  `Get-Counter '\Process(ferrous_qt)\% Processor Time'`; time one collection change with
  `[qml]`-free instrumentation (console.time) around `programCanvasItems()`.
  Acceptance: overlay rebuild < 2 ms at 60 sources. Falsifier: if the rebuild is already < 1 ms,
  leave it alone.
- **Class:** polish (bound for larger collections).

---

### C11 — `frameSwapped` drives a QML property write on every present

- **Metric:** UI thread % (tiny), 120 property writes/s.
- **Where the cost is:** `ui-qt/Main.qml:1442-1445`
  (`function onFrameSwapped() { root.framesThisSecond += 1 }`) — a QML property write plus a
  binding notification per present, i.e. ~126/s today and ~63/s after C1. The value is only read
  once a second by the timer at `:1451-1475` for the toolbar/preview FPS chip.
- **Direction / size / risk:** count the swaps in C++ (the `main.cpp:1043-1050` connection already
  sits on `frameSwapped`) and expose the 1 Hz rate, or keep the QML counter but only bind it while
  the chip is visible. Expected: noise-level CPU, but it removes a per-present QML write from the
  same thread that syncs the scene graph. Risk: none (the readout can be one tick late). No pixels.
- **Measure:** the same idle/active CPU delta as C9; acceptance is "no regression", so this is
  only worth doing while touching the fps plumbing.
- **Class:** polish.

---

## What this audit did not do

- No build, no run, no counter instrumentation (the numbers are read from `docs/`).
- No engine-side review (`ferrous-render` / `ferrous-ffi` acquire, publish or damage gating) — that
  is the other audit's scope. C2 and C4 depend on engine-side numbers only as quoted from
  `docs/GPU-BUDGET.md`.
- The native child-HWND fallback (`previewcontroller.cpp`, `d3drenderer.cpp`) and the source
  projectors were only read where they share the ring protocol.
- Nothing here is a decision to change pixels, DPI behaviour, dock float/undock semantics or device
  loss handling; C1, C3 and C7 are the ones with a real risk in those areas and each names the
  case it must re-verify.

---

## `--verify`-only paths that must stay out of the production hot path

These exist to make evidence runs deterministic. They are fine where they are; nothing new in the
preview path may start calling them per frame or per present:

| Path | Where | Why it must stay verify-only |
|---|---|---|
| `verifyInjectGpuStats` / `verifyReleaseGpuHold` / `verifyNoteEngineFrame` and `setGpuStatsVerifyHold` / `injectStatsJsonForVerify` | `sharedpreviewcontroller.cpp:98-113`, `:335-388`; `enginebridge.cpp` (`injectStatsJsonForVerify`, `setGpuStatsVerifyHold`) | They synthesise a stats document through the real parser and hold the live 1 Hz fold off. A production call would fabricate a GPU reset banner and mask the real one. |
| The verify case chain (`sharedPreview`/`verticalPreview` reads, `previewBridge.capture`, GPU-reset cases 250-259, vertical ring case) | `Main.qml:2366-2397`, `:2571-2573`, `:2673-2701`, `:6076-6180`, `:8653-8661`, `:9163-9179` | 1.2 s `repeat` timer, a 5 s watchdog, `grabToImage` captures and synthetic ring events. `--verify` is the only mode that may spend a present on a screenshot. |
| `verifyFixtures` overlay `Popup`/`ComboBox` and `overlayProof` | `PreviewPanel.qml:349-352`, `:69-76`, `:993-1030` | They are hidden in product runs but still instantiate; they exist to prove QML overlays compose over the shared texture. Do not "optimise" them away, and do not let them appear outside `--verify`. |
| `--show-panel` / `--hide-panel` / `--float-panel` / `--screenshot[-after]` / `--quit-after` / `--studio-mode` / `--bench` | `main.cpp:503-560`, `:966-990`; `Main.qml:2248-2260`, `:2316-2340` | Layout/evidence drivers. `--bench` is the only non-verify path that logs `[qml] compositor fps`; it is the cheapest present counter we have, so keep it working. |
| `pvwRingWanted = false` | `PreviewPanel.qml:60-64` | Keeps the 9:16 wedge off the vertical ring after the second-consumer crash. Never make it a real demand. |

---

## Top 3 things that are correct and must not be "optimised"

1. **One shared 16 ms frame driver, with items reporting liveness only** —
   `textureitem.cpp:30-96` (`PreviewFrameDriver`), `requestPreviewFrame` call sites at
   `textureitem.cpp:917-919`, `studiobridge.cpp:1142-1144`, `verticalpreviewcontroller.cpp:1078-1081`.
   Going back to per-item `update()` + `window->update()` is what produced the 155-199 fps readings
   (`docs/GPU-BUDGET.md:181-183`). Any change here should make the driver *smarter about when* to
   tick (C2), never split it.
2. **The fence protocol: acquire in the sync, GPU-side `Wait` before Qt records its draws, `Signal(free_value)` from `afterFrameEnd`, one lease per painted frame, 8-frame generation retirement** —
   `textureitem.cpp:488-596` and `:624-639`, `verticalpreviewcontroller.cpp:776-830`,
   `studiobridge.cpp:847-923`, and the careful "close out the acquire even when the picture cannot be
   imported" path in `projectorwindow.cpp:1234-1580`. Do not move the `Wait` to the GUI thread, do
   not signal before submission, do not shorten the retirement window, and do not drop the
   `lastSignalled` guard.
3. **The demand rule: a ring is requested only while a pane is on screen, and the shell never asks
   for a ring nobody draws** — `Main.qml:569-610` (the three `paneVisible` bindings, gated on
   `root.layoutReady`), `sharedpreviewcontroller.cpp:147-192`, `enginepreviewsource.cpp:61-97`,
   `verticalpreviewcontroller.cpp:153-177`, `studiobridge.cpp:138-155`. It is the reason a closed
   dock costs 0 % (`docs/GPU-BUDGET.md:100`). C4 is a *hole* in this rule, not an argument against it.

Three more that are already right and should stay that way: the letterbox/aspect math is pure
binding geometry evaluated on resize, not per frame (`PreviewPanel.qml:574-577`); the Vertical
dock's plan/placement model is event-driven with no timers anywhere in `verticalbridge.cpp`
(grep: no `QTimer`) — do not add one; and the local fallback redraws **one** shared texture in
place under the keyed mutex (`videoproducer.cpp:544-604`) instead of publishing a new one per frame
— do not "improve" that into a per-frame publish/import (see C8 for why the serial guard on that
path must stay).

---

## Measurement sequence (run by the owner; 3-5 commands)

```powershell
# 0. one-time: build + set the Qt env the exe needs
$env:QT_ASSUME_STDERR_HAS_CONSOLE = "1"

# 1. Presents vs paint rate (C1) and ring rate, moving content, program dock open
ui-qt\build\ferrous_qt.exe --bench 2>&1 |
  Select-String '\[qml\] compositor fps|shared-preview-stats|\[texture\] engine shared frame'
#   baseline:  compositor fps ~120-127, ring fps 60   -> ratio ~2.0
#   accept:    compositor fps <= 1.15 x ring fps; pipeline-budget PASS; --verify-smoke preview block green

# 2. Repaint loop vs ring rate for the 30 fps panes (C2)
#    needs a profile with video.vertical = [1080,1920] (tools\vertical-cost.ps1 seeds one)
ui-qt\build\ferrous_qt.exe --bench --hide-panel preview --show-panel vertical 2>&1 |
  Select-String '\[qml\] compositor fps|\[vertical-preview\] live|shared-preview-stats'
#   baseline:  compositor fps ~90 with the vertical ring live at 30 (62.5 paints + 30 extra presents)
#   accept:    compositor fps <= 2.1 x the vertical ring fps while C1 is unfixed (paints <= 1.15 x
#              ring fps), <= 1.15 x once C1 lands, and a stall still recovers
#              (run the GPU-reset verify case after the change)

# 3. Vertical ring cost, docked / closed / floating (C4)
pwsh -File tools\vertical-cost.ps1 -Scene animated -Seconds 20
#   reference: V visible 17.9 %, V closed 9.4 %, floor 0.0 %   (docs/GPU-BUDGET.md:100)
#   then the float hole:
ui-qt\build\ferrous_qt.exe --float-panel vertical --quit-after 40000 2>&1 |
  Select-String 'vertical-preview|\[texture\] engine preview generation'
#   (sample nvidia-smi in a second terminal)
#   accept: floating run within +-0.5 pp of "V closed (H visible)"

# 4. Idle floor (C9) + fallback resize behaviour (C8)
$p = Get-Process ferrous_qt; $c = $p.CPU; Start-Sleep 30; "{0:N2}% of one core" -f (($p.CPU - $c) / 30 * 100)
#   run it against: ui-qt\build\ferrous_qt.exe --hide-panel preview --quit-after 40000
#   about:      all preview panes hidden -> 0 paints, <= 1 log line/s, <= 0.5 % of one core
#   fallback:   with the engine ring not live, drag the Preview dock's edge for 10 s, then
#               Get-Process ferrous_qt | Select-Object WS,HandleCount   (before/after)
#               and count `[texture] imported` lines in that window
#               (accept: WS back within 5 MB, <= 30 imports for the drag)

# 5. The gate (any merge or release candidate)
pwsh -File tools\gpu-probe.ps1 -ExePath "ui-qt\build\ferrous_qt.exe" -Launch   # phase 3D table
pwsh -File tools\pipeline-budget.ps1                                           # PASS, no new regressions
ui-qt\build\ferrous_qt.exe --verify --verify-dir ui-qt\build\verify            # full evidence run
```

**Global acceptance for any candidate in this document:** no raise in the `gpu-probe` preview
phases, `pipeline-budget` PASS with no new regression, `--verify` (full) green including the GPU
reset (250-259), vertical ring and canvas-edit cases, and `docs/GPU-BUDGET.md` §5/§6 updated with
the before/after numbers. A candidate that cannot show its line going the right way is not landed.

---

## S1 status — can the egui shell take the preview off the CPU read-back? (spike, 2026-12-07)

**Question:** make the classic egui shell's program pane sample the engine's GPU picture behind
`FERROUS_GPU_PREVIEW=1`, as the Qt pane does, instead of `take_preview()` + an egui texture upload.

**Answer, in three parts.**

1. **The wgpu/D3D12 import is feasible and stable here.** wgpu is **30.0.2** (`cargo tree -p
   ferrous -i wgpu`: `eframe 0.37` → `egui-wgpu 0.37` → `wgpu 30.0.2`, the same crate
   `ferrous-render` uses). There is no `open_shared_*` helper, but the pieces are public:
   `wgpu::hal` is re-exported (`pub extern crate wgpu_hal as hal`),
   `wgpu::hal::dx12::Device::texture_from_raw(ID3D12Resource, format, dimension, size, mips,
   samples)` (`wgpu-hal-30.0.2/src/dx12/device.rs:465`), and `wgpu::Device::create_texture_from_hal::
   <hal::api::Dx12>(hal_texture, &desc, initial_state)` (`wgpu-30.0.2/src/api/device.rs:341`, behind
   `wgpu_core`, i.e. native). Opening the NT handle is the caller's job:
   `ID3D12Device::OpenSharedHandle` (windows crate) for both the texture and the per-consumer fence,
   then `hal::dx12::CommandQueue::add_wait_fence` / `add_signal_fence` on the app's own queue.
   Requirements: **same adapter** (compare `SharedPreview::luid` with `GetAdapterLuid()`),
   **read-only usage** (`TEXTURE_BINDING` only — an opened shared resource is not a render target or
   copy destination), `initial_state = TextureUses::UNINITIALIZED` so the first barrier is
   `COMMON → PIXEL_SHADER_RESOURCE` (legal because the ring texture has `ALLOW_SIMULTANEOUS_ACCESS`),
   the producer's `signal_value` waited before the sampling submit and `free_value` signalled after
   it, and the borrowed handles never closed.
   **Proved, not assumed:** `crates/ferrous-render/src/shared.rs` `d3d12_import::
   a_second_device_samples_a_published_slot_through_its_nt_handles` — a second wgpu D3D12 device on
   the same adapter opens a published slot's texture and fence handles, wraps it, waits, samples it
   into an 8×8 RGBA target, reads back exactly the red the producer cleared, and its `free` signal
   reaches the fence (`cargo test -p ferrous-render --lib shared::d3d12_import`). The code is inside
   that test module on purpose: nothing in the app or the compositor calls it, so the tree carries
   no half-switch — it is the evidence for a later decision, not a dead path.

2. **The saving S1 asks for already exists in the egui shell, without the ring.** With
   `settings.video.gpu_preview` on, `share_window_device` lends eframe's adapter/device/queue to the
   compositor *before* `Engine::start`; the compositor then draws `PreviewPass` (preview-sized, not
   canvas-sized) on that device and the shell registers it with `register_native_texture`
   (`app.rs` `register_window_preview`, the `window_preview` slot). That path has **0 read-backs and
   0 uploads** by construction — `ferrous-render/src/lib.rs:708` drops the BGRA read-back when the
   preview is on the window's device. It is off only because the setting defaults to `false`
   (`docs/archive/STARTUP-UI-BUDGET.md` S1). What was missing was a way to A/B it without editing a profile,
   so the spike adds `FERROUS_GPU_PREVIEW=1|0` (launch-only override; the profile is not written).

3. **The ring route is worse for egui, measured by what it costs:**
   - the program ring is allocated at **canvas size**, three slots: ~24 MB VRAM at 1080p, ~96 MB at
     4K, against one preview-sized texture for `PreviewPass`;
   - a live ring **turns the compositor's memo off** (`ferrous-render/src/gpu.rs`,
     `shared_preview_live`: a memo hit would skip the submit a consumer waits on), so a still scene
     composes and publishes every frame instead of being reused — a regression against "idle stays
     idle" and B4, which the window-device path keeps;
   - `publish_shared_preview` does not call `frame_notify` (the Qt shell polls), so the egui shell
     would need an engine-side wake per publication;
   - eframe has **no post-submit hook** (egui submits inside `run`, after `App::ui`), so the lease's
     `free` signal has to ride the *next* frame's submit. Correct, but a UI that stops painting
     leaves three slots held and back-pressures the producer, which then needs the demanding "turn
     the request off when the pane is not painted" rule.

**Status:** stopped at (1). The app change is the flag over the existing window-device path, default
off, CPU/window fallbacks untouched. The ring stays Qt-only until it has a "publish only when the
picture changed" gate and a canvas-sized ring is shown to be cheaper than one preview-sized pass.

**A1/B4 for egui:** A1 does **not** apply — it keys on the *Preview* target's consumers, and the
egui shell never enables that target; studio mode's CPU preview still needs the program picture, so
with `gpu_preview` on that read-back is still paid. B4 applies in its window-device form: an unchanged
scene returns no new publication, `window_preview()` returns `None`, the pane keeps the last egui
texture and nothing is uploaded (the `side_memo` atlas itself is preview-target only).

**Measure (owner).** `FERROUS_PERF_LOG=1` prints the engine's 5 s pipeline line (`readbacks X (bgra
Y)`) and, new, the app's `program preview: N uploads/s, M MB/s from the CPU`; the launch log shows
`GPU preview: the compositor draws on the window's Dx12 device` with the flag on. Both counters must
read `0` with `FERROUS_GPU_PREVIEW=1`, and `readbacks`/`bgra_readbacks` stay at the read-back rate
with it off. The flag is a *process* switch: it moves the compositor onto the window's device, so the
per-PID GPU rows (not only the counters) are the real check:

```powershell
# A/B the same 30 s idle preview, one launch per state, same scene/profile:
#   off: (nothing)                     on: $env:FERROUS_GPU_PREVIEW = "1"
$env:FERROUS_PERF_LOG = "1"; <exe>     # or the built ferrous.exe

# per-engine GPU for that process over 30 s (3D / Copy / VideoDecode / VideoEncode / VideoProcessing)
$p = Get-Process ferrous; $end = (Get-Date).AddSeconds(30)
$rows = while ((Get-Date) -lt $end) {
  (Get-Counter '\GPU Engine(*)\Utilization Percentage').CounterSamples |
    Where-Object { $_.InstanceName -like "*pid_$($p.Id)_*" } |
    ForEach-Object { [pscustomobject]@{ engine = ($_.InstanceName -split '_')[-1]; pct = $_.CookedValue } }
  Start-Sleep -Milliseconds 250
}
$rows | Group-Object engine | ForEach-Object {
  [pscustomobject]@{ engine = $_.Name; meanPct = [math]::Round(($_.Group.pct | Measure-Object -Average).Average, 2) }
} | Sort-Object meanPct -Descending | Format-Table

# dedicated VRAM for the same process
(Get-Counter '\GPU Process Memory(*)\Dedicated Usage').CounterSamples |
  Where-Object { $_.InstanceName -like "*pid_$($p.Id)_*" } |
  Select-Object InstanceName, @{n='MB';e={[math]::Round($_.CookedValue/1MB,1)}}
```

Accept: 3D and Copy fall or stay flat (one device instead of two, no preview texture upload), VRAM
falls by the second device's footprint, and the CPU read-back is gone. Falsifier: a *raise* in 3D or
in `VideoProcessing` on the same scene means the device share costs more than the read-back saved and
the flag stays off by default (the CPU path is still the profile default).

Tests: `cargo test -p ferrous-render --lib shared::d3d12_import` (the cross-device import above) and
`cargo test -p ferrous-engine --test shared_preview_lease` (lease acquire/release/refusal, the
publication hold, and `readbacks`/`bgra_readbacks` flat for a ring-served pane).


