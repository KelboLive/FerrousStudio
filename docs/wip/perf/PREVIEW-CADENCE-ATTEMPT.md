# Preview cadence / per-present bind — attempts and measurement

Status: **parked 2026-12-07.** The candidate (AUDIT-PREVIEW C1/C2: stop the 60 Hz present loop and move
the texture bind ahead of the paint) is not shipped; the three consumer files are back at `bf54d86`
plus the independent `EngineBridge::m_engineDestroying` deadlock guard. The full patch of the last
attempt is kept outside the tree (`preview-c1c2-v2.patch`, temp dir) for the next design.

## Why it matters

Measured baseline (`--bench`, 8 s, `FERROUS_PERF_LOG=1`): compositor **93–98 fps** while the
program ring publishes ~30 fps in bench mode. Audit C1 measured 126–129 presents against 63 paints
on a 60 fps ring (a second full-window composite per painted frame: −2.3 pp GPU static, up to
−17 pp recording). C2: the serial gate in the 16 ms preview tick was dead code.

## Attempt 1 — cadence gate + prefetch (agent)

- Per-item tick asks the shared driver only at the ring's cadence (30 fps → ~31 asks/s), cancels the
  ask otherwise, 4 Hz heartbeat while not delivering, hidden/minimised withdraw.
- `TextureNode::acquireEngineFrame()` called from `afterFrameEnd`, so the `setTexture` bind lands
  before the next sync instead of during the paint.
- Measured: compositor 95–96 → **73 then 63**; shared-preview `frames=` froze at 181 for the last
  ~3 s (fps decayed 29.97 → 17.98), then `AcquireSync(1) timed out` and `keyed mutex acquire timed
  out` on the local fallback. The pane stalled and fell back to a frozen gradient.

## Attempt 2 — lease lifecycle + ring-rate cadence (agent)

Root cause found: the engine derives the consumer index from the live lease count and the program
ring runs **consumers = 1**, so one unreleased lease blocks every later acquire of that generation
permanently. The prefetch lease spans a frame boundary and was stranded by (a) a wrapper dropped on
a window change, (b) the engine context cleared before the next paint, (c) the pane stopping
presentation. Fixes: one-lease-at-a-time guard, release before abandoning a wrapper / clearing the
context, a 1 s lease watchdog, hide clears the request, cadence from the ring's **actual** publish
rate, plus `[texture] cadence …` canaries and a "not advancing" warning.

Measured after attempt 2: compositor **78 → 8 → 7**, `[texture] cadence | asks 30 paints 0 | ring
frames 195 (advancing)`, i.e. the window stopped presenting while the ring kept publishing. Worse
than the baseline.

## Decision

Revert to the committed consumer path; keep the engine-side `m_engineDestroying` guard (reset()
holds `m_engineMutex` while `m_destroy` joins the render thread, and the render thread releases a
lease in `releaseResources`; without the guard that is a deadlock). Re-measured after the revert:
**95–98 fps**, identical to baseline.

## Recommendation for the next attempt

Do not hold a lease across a frame boundary with `consumers = 1`. Either:
1. replace `QSGSimpleTextureNode` with a `QSGGeometryNode`/`QSGMaterial` that swaps the sampled
   texture in `updatePaintNode` without `markDirty` (audit C1 option 2), keeping the acquire/lease
   exactly where the committed code has it; or
2. raise the program ring to 2 consumers while the preview dock draws it (now supported by the
   projector work), so a prefetched lease can coexist with the painting one — measure VRAM and the
   producer wait set first.
The cadence gate alone (C2) is separable and should be attempted on its own, with the
`[qml] compositor fps` counter and the 30 fps ring as the acceptance test.
