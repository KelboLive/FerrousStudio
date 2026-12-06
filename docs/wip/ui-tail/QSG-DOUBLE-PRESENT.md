# QSG double-present — cause, experiment, fix options

Measured 2026-12-05 on the integrated shell (RTX 4070 Ti SUPER, 2560×1440 at 240 Hz).

## Symptom

A live preview paints **~62–63 QML frames/s** (`updatePaintNode` counted for 16 s) but the window
reports **~126–130 presents/s** (`QQuickWindow::frameSwapped`, which the status/preview fps labels
also count). A minimal Qt Quick window on the same box reports 240 swaps and 240 `afterFrameEnd` per
second — one swap per frame — so the duplicate is Ferrous, not Qt.

## Experiment

Temporary C++ counter on `frameSwapped`, 9 s run each, static desktop, same build:

| build | presents/s | updatePaintNode/s |
|---|---|---|
| `setTexture()` in `acquireForRender` / `waitEngineFrame` (current) | 126–129 | 63 |
| same-pointer guard `if (texture() != next) setTexture(next)` | 126–129 | 63 |
| both `setTexture()` calls removed (preview stale, measurement only) | **65–68** | 63 |

The guard does nothing because the engine's 3-slot ring hands a different `QSGTexture` wrapper each
frame. Removing the bind removes the second frame; the preview then stops updating, so the bind is
required, but its **timing** is the bug.

## Mechanism

`QSGSimpleTextureNode::setTexture()` marks the node dirty (`DirtyMaterial`). The engine path calls it
from `beforeRendering`, i.e. **after** the scene-graph sync for the frame being drawn. Qt therefore
sees a dirty node after the frame and schedules a second frame; that second frame does no
`updatePaintNode` work (63 stays 63) but composites the whole window again.

The keyed mutex / lease is held across the draw, which is why the acquisition lives in
`beforeRendering` in the first place (do not move the wait to the GUI thread).

## Fix options (ordered by risk)

1. **Acquire at the end of the previous frame (post-present), bind before the next sync.**
   In `afterFrameEnd`, release the current lease and acquire the next published slot (non-blocking,
   after the fence has had the whole frame to signal), then `setTexture`. The mark now lands before
   the next frame's sync, so it is consumed by the frame the driver already requests — no extra
   present. Needs the lease to span acquisition → next frame's draw (one slot for an extra frame;
   the ring has 3). Medium risk: touches the lease/mutex lifetime, must keep "the render thread never
   blocks".
2. **Custom `QSGGeometryNode` + `QSGMaterial`** whose texture pointer is a field read at draw time
   (`updateSampledImage`), set in `beforeRendering` without `markDirty`. No second frame by
   construction. Highest correctness, highest cost: needs QSB shaders (`qt_add_shaders`), a material
   and a node replacing `QSGSimpleTextureNode`; must keep the same lease handling and alpha/blend
   behaviour.
3. **Accept it for the beta** and document. Cost is one extra full-window QML composite per preview
   frame; the engine compose is untouched. The gate measured 2.3 % mean GPU on a static desktop and
   12–17 % under recording, so this is a UI-efficiency item, not a pipeline cost.

## Evidence

- `docs/GPU-BUDGET.md` §5 (summary and policy).
- Raw counts: the runs printed `[frames] presents/s` and `[paint] updatePaintNode/s`; the temporary
  code was removed after the experiment.
- Re-measure with the same counter, one static desktop run and one moving-desktop run, before/after
  the chosen fix; report `nvidia-smi utilization.gpu` as well as the paint/present counts.
