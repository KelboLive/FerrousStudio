# Preview cadence / per-present bind — attempts and measurement

Status: **landed 2026-12-07 (`c30bf9b`), attempt 3.** The programme preview pane now prefetches the
next ring slot from `afterFrameEnd` and holds two leases on a two-consumer ring; the device-loss
wedge the first gate found is fixed in the same commit. Attempts 1 and 2 below are the history that
produced the design; their "parked" and "revert" conclusions are superseded.

> Attempt 1 and 2 (below) were reverted to `bf54d86` at the time, plus the independent
> `EngineBridge::m_engineDestroying` deadlock guard. That patch is still kept outside the tree
> (`preview-c1c2-v2.patch`, temp dir) for reference; attempt 3 is what shipped.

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

## Attempt 3 — two-consumer ring + prefetch (landed 2026-12-07)

The route from the recommendation above, implemented: the pane may hold **two** leases on the
programme ring (one painting the frame on screen, one prefetched for the next), so the extra lease
can no longer block the next acquire. `EngineBridge::previewSharedEnableFor` now takes the owner's
asked count and raises it to `ringConsumersFor(owner, asked)`; a pane that draws the ring asks for
2, projectors add their open counts, the total is clamped to the engine's `MAX_CONSUMERS = 4`, and a
join never lowers the count. `ProjectorWindow` re-requests when the dock joins a ring it created at
1. The engine line now prints the consumer index, so the shape is visible:
`engine shared frame 1280 x 720 BGRA8 gen 1 slot 0 consumer 0 / 2`.

Attempt 2's lifecycle fixes are back, with the marker race fixed: one lease per node, release before
dropping a wrapper or clearing the engine context, a single mutex-guarded `(token, generation, age)`
triple claimed by either the node on the render thread or the 1 s watchdog on the GUI thread (never
both), the watchdog releasing the CPU lease without signalling (the node signals at its next
`afterFrameEnd`), hide/minimise clearing the request, and a 4 Hz heartbeat while not delivering.

Measured (`--bench`, 8 s, `FERROUS_PERF_LOG=1`, ring at 30 fps):

| run | compositor fps | ring fps | asks | paints | pads |
|---|---|---|---|---|---|
| baseline (`bf54d86`, C3 only) | 95–98 | 30 | — | ~63/s | 2.0 presents/paint |
| attempt 3, default composition | **35, 36, 37** | 28.8–30.6 | 31–32 | 31–32 | 1.16 |
| attempt 3, mixer dock hidden | 26–35 (mean ~30) | 27–31 | 21–32 | 22–35 | ~1.0 |

`[texture] cadence … path ring`, ring frames strictly increasing, `leaseMs 1–34`, one
`AcquireSync(1) timed out` at cold start before the first shared frame (then none), no
`keyed mutex` timeout, no stall, no fallback to the local gradient. The window's remaining frames
above the ring rate are the loudness meter (4 Hz) and other UI repaints, not the pane: with the mixer
dock hidden the window tracks the ring 1:1.

Acceptance was ≤1.15× the ring. The pane meets it (present-per-paint 2.0 → ~1.0); whole-window fps is
1.15–1.28× with the default composition for the reason above. Studio and vertical items keep their
single-lease cadence: their rings are still enabled with `consumers = 1` and their slot caches are
keyed `(generation, slot)`, so a prefetch lease there is exactly attempt 2's starvation; their C2
saving stays on the table.

### Attempt 3 — the GPU-reset verify wedge (2026-12-07)

Failure: `ui-qt\build\ferrous_qt.exe --verify --verify-dir … --verify-from 253 --verify-to 257`
(the block that injects the GPU epoch changes and the CPU-compositor fallback) is deterministic: the
window goes Not Responding and the log stops after `[shared-preview] active path -> engine shared
texture | engine: engine shared stalled` / `[shared-preview-stats] … frames=221`, with
`[texture] prefetched lease held for … ms with no present; released gen …` just before it. The
full-suite run wedges at the same case (`verify-batch3.err.log`, case 255's cpu-fallback injection).

Cause: a slot whose fence free value is never raised. The producer stages
`ID3D12CommandQueue::Wait(free)` when no slot is free; the wait is ahead of the ring's own signal on
the same queue, so it is permanently unsolvable and every submission behind it stops. The ring has
three slots, and the shell had three ways to strand one — the state `docs/archive/wip/redteam/COUNTER.md`
§2.1 already describes ("all three slots stranded at the same time … the deadlock is
self-sustaining"):

1. `EnginePreviewSource::tryReopenGeneration()` (removed) took a lease **on the GUI thread** to prove
   the rebuilt ring was acquire-able, released the CPU lease, and never raised the fence. The
   consumer index comes from the live lease count, so whenever the pane already held its prefetched
   lease the probe got index 1 — an index the pane never acquires again — and the slot stayed held
   forever. One leak per GPU epoch change.
2. The 1 s lease watchdog released the CPU lease *without* the fence signal, on the premise that the
   node's next `afterFrameEnd` would raise it. When the window stops presenting (a `grabWindow`
   screenshot, a hidden pane, a device loss) that `afterFrameEnd` never comes. One leak per abandoned
   lease — which in a verify run is once per screenshot.
3. `TextureNode::releasePendingLease()` still skips the signal when Qt's D3D11 context is gone; that
   is only reachable on device loss (the generation is dead, so its fences are moot) or teardown.

Fix (in the tree, pending the verify run):

- No GUI-thread lease anywhere. The re-open is detected from the render thread's own `noteFrame`
  (which already reports the generation it drew), plus the folded `gpu.cpu_fallback` flag for the
  "rebuild fell back to the CPU compositor" case and a 30 s bound. The banner still clears in one
  attempt; `SharedPreviewController::gpuOpenGeneration` is fed by the same report.
- The watchdog now finishes the release: it raises the slot's `free_value` and then releases the CPU
  lease. The signal is sent from a lazily created D3D11 device on the engine's adapter
  (`ID3D11Device5::OpenSharedFence` + `ID3D11DeviceContext4::Signal`/`Flush`), because the only
  fence owner in the process is the engine and the render thread's device is not usable from the
  GUI.
- Safe point: a lease opened in `afterFrameEnd` is sampled only by the *next* `updatePaintNode`.
  If the item's paint count has not moved since the acquire, no sync has gathered the bound texture
  for a draw, so no submission can reference it — and the slot's previous sampling was already
  signalled free, which is what let the producer publish into it. A lease opened inside the sync is
  sampled by that same frame, so the watchdog never uses the counter there; the node raises the
  fence from its own `afterFrameEnd`, and the watchdog only takes over after a further second
  (`kLeaseSignalDeadlineMs`, 2 s from the acquire) with no present at all. Raising a value twice is
  harmless: the fence is monotonic.
- The GUI release is `previewSharedReleaseBounded` (try-lock, retried next tick), so the item tick
  cannot block the GUI thread on the engine mutex.
- The ring's consumer count is unchanged (the pane still asks for 2), so the prefetched lease still
  cannot block the next acquire.

## Decision after attempt 2 (superseded by attempt 3)

Attempt 2 was reverted to the committed consumer path; the engine-side `m_engineDestroying` guard
was kept (reset() holds `m_engineMutex` while `m_destroy` joins the render thread, and the render
thread releases a lease in `releaseResources`; without the guard that is a deadlock). Re-measured
after that revert: **95–98 fps**, identical to baseline. Attempt 3 (above) is what shipped.

## Recommendation for the next attempt (written after attempt 2; attempt 3 took option 2)

Do not hold a lease across a frame boundary with `consumers = 1`. Either:
1. replace `QSGSimpleTextureNode` with a `QSGGeometryNode`/`QSGMaterial` that swaps the sampled
   texture in `updatePaintNode` without `markDirty` (audit C1 option 2), keeping the acquire/lease
   exactly where the committed code has it; or
2. raise the program ring to 2 consumers while the preview dock draws it (now supported by the
   projector work), so a prefetched lease can coexist with the painting one — measure VRAM and the
   producer wait set first.
The cadence gate alone (C2) is separable and should be attempted on its own, with the
`[qml] compositor fps` counter and the 30 fps ring as the acceptance test.
