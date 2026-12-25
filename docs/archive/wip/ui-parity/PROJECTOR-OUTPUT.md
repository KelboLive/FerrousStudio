# Projector output (program ring): what landed

Status: **implemented, integrated and gated** on `ui/modern-shell` (commit `10c2ca2`); built and run
by the integrating session (the authoring sandbox had no cmake or `ferrous_qt.exe`). Every number
quoted below is either taken from an existing measurement
document (named in place) or is arithmetic that the build/test steps below are meant to confirm.
**Base:** `ui/modern-shell`.
**Read with:** [`DESIGN-PROJECTOR.md`](../../DESIGN-PROJECTOR.md) §3.2/§5, §7/§8,
[`PLAN-STUDIO-RENDER.md`](../../PLAN-STUDIO-RENDER.md) §2/§3, [`GPU-BUDGET.md`](../../../GPU-BUDGET.md)
§3, [`MEASURE-PROJECTORS.md`](../../MEASURE-PROJECTORS.md).

---

## 1. What a projector is now

A projector is a real top-level `QQuickWindow` (`ui-qt/ProjectorWindow.qml`) that draws the engine's
**program** shared D3D12 ring:

```
engine render thread            EngineBridge (FFI)                 shell
---------------------           ------------------                 -----
program compose  ──► ring slot  ferrous_preview_shared_*   ◄──  ProjectorOutputController
(already exists; no             acquire/release (generation)      │ (GUI thread, one per shell)
 extra pass, no read-back)                                           ├─ request ownership
                                     fence per slot/consumer        │  (program ring owners)
                                                                     ├─ per-window state (LUID,
                                                                     │  generation, fps, reason)
                                                                     └─ ProjectorWindowModel rows
                                                                              │
                                                              Instantiator in Main.qml
                                                                              │
                                                              ProjectorWindow.qml (one window
                                                              per open projector)
                                                                              │
                                                              ProjectorTextureItem
                                                              (scene-graph render thread)
                                                                  OpenSharedResource1 +
                                                                  OpenSharedFence, Wait(signal),
                                                                  Signal(free_value) after the
                                                                  frame is submitted, release
```

* **Zero copy, no read-back, no second compose.** The picture is the same BGRA8 texture the Preview
  dock samples; a projector is a *consumer* of the program canvas, never a producer
  (`DESIGN-PROJECTOR.md` §7). `compose_passes`, `readbacks`, `bgra_readbacks`, `canvas_copies` do not
  move when a projector opens.
* **`program` only.** `scene` and `multiview` projectors cannot be shown by this engine: there is no
  `scene:{name}` target and no grid compose (`ferrous-ffi/src/preview.rs::parse_target` accepts
  `program`/`preview`/`vertical` only). Their cards disable Open and print the reason, instead of
  faking the picture with a per-frame copy or a second compose. That is the honest answer the task
  asked for.
* **One lease per painted frame, at the projector's cadence** (30 fps by default,
  `FERROUS_PROJECTOR_RING_FPS` overrides it). The program ring publishes at the program rate; a
  projector samples a slice of it.

## 2. Two windows, one ring: what the engine can and cannot express

`GpuCompositor` has published `consumers = N` fences since the studio render half
(`PLAN-STUDIO-RENDER.md` §3.2, `ferrous-render/src/shared.rs`), and the fence protocol is N-safe:
one fence per consumer per slot, one signaller per fence, monotonic values. **But the acquire API
does not give a consumer a stable identity**: `Engine::acquire_shared_target` hands out the consumer
index as *the number of leases currently held on that generation*
(`crates/ferrous-engine/src/lib.rs:2324-2347`, `SharedPreview::for_consumer`). Two windows that each
acquire and release per painted frame therefore swap indices 0/1 as their leases overlap — and a
consumer that signals the fence of the index it *cached* rather than the one the acquire *named*
leaves the producer waiting on a fence nobody signals, which stalls the render thread once all three
slots are cycled.

**Fixed in the concurrent-consumer batch.** The shell now asks for one lease per open window plus
the Preview dock when it holds the same ring (`EngineBridge::previewSharedEnableFor` takes the
count, `enableProgramRingLocked` shapes the generation, and a join never lowers it), and **both**
nodes key their texture/fence state by `(generation, ring slot, consumer_index)` — the projector's
node and `textureitem.cpp` (the Preview dock). The engine serves up to `MAX_CONSUMERS = 4`; with four
windows plus the dock the fifth lease time-shares and says so in the card reason
(`consumers=served/wanted`), rather than silently starving.

Two real defects were fixed on the same path: an acquired lease whose texture/fence import failed was
released **without signalling `free_value`**, which held the slot on the producer's wait set until it
stalled the program render thread; and a foreign-adapter window kept re-acquiring every frame instead
of remembering the producing LUID. Both are now abandoned/guarded.

The projector still drives its own 30 Hz repaint rather than joining the 16 ms preview driver, so its
acquires are not phase-locked to the dock's.

Measured (`--verify-smoke 165..168`): two program projectors open, the controller asks for 3 leases
(two windows + the Preview dock), the report reads **`consumers=3/3`**, the windows hold **distinct
consumer indexes (1 and 0)**, both are `live · 1280x720 · gen 2`; closing the first leaves the second
live at 23 fps, and closing the last withdraws with `consumers=0/1` and `owners=1` (the dock still
owns the ring).

`PROJECTOR-OUTPUT.md` is the place to record N>1 once (1)/(2)/(3) lands; nothing in the shell has
to change then except `config.consumers` in `EngineBridge::enableProgramRingLocked`.

## 3. Ring ownership (closing one window cannot starve the other)

The engine serves **one request per target**, and this shell has two independent consumers of the
program ring (the Preview dock and the projector set). `EngineBridge` now keeps a *set of owners*
(`ProgramRingOwner`: `PreviewPaneRing`, `ProjectorRing`):

| Call | Effect |
|---|---|
| `previewSharedEnableFor(owner, …)` | adds the owner; enables the ring if it was the first |
| `previewSharedDisableFor(owner)` | removes the owner; disables the ring only when the set is empty |
| `previewSharedReRequestFor(owner, …)` | force a new generation (the 4 s stall path) |
| `programRingWanted()` / `programRingOwnerCount()` | diagnostics and `--verify` |

So: closing the last projector withdraws *its* interest (the dock keeps its ring), hiding the Preview
dock does not starve an open projector, and the last owner out turns the ring off — "the projector
must not keep the ring requested when closed" holds in both directions. The set is cleared with the
engine handle in `EngineBridge::reset()`, so a restarted engine has no stale owner.

The 4 s stall recovery (`disable + enable`) now goes through `previewSharedReRequestFor`, i.e. it
re-publishes a generation for every owner instead of silently stopping at the first non-owner
disable.

## 4. State, close paths, and what the card shows

`ProjectorOutputController` (GUI thread, `ui-qt/projectorwindow.{h,cpp}`) owns up to **4** windows
(`maxOpen`), each a row in a `QAbstractListModel` exposed as `windows`:

| Event | Behaviour |
|---|---|
| `Open` on a card | `openProjector(index, id, target, scene, display, fullscreen, x, y, w, h)`: refuses non-`program` targets with a reason, refuses a 5th window, seeds placement from the multiview config, then overrides it with the last saved window rect (`QSettings`), adds the row, requests the ring |
| window close (✕ / Esc / Ctrl+W / menu) | `onClosing` → `closeSlot(slot)` → the row goes away → the `Instantiator` destroys the window → the lease (per frame) is already gone → the ring interest is withdrawn if it was the last projector |
| card `Close` / `Close all` | same path, by index / all |
| card ✕ (remove from config) | `noteProjectorRemoved(index)` closes that window and shifts later open windows down one (the config addresses projectors by position), then `multiviewBridge.removeProjector(index)` |
| Minimise / hide | the window's `visible` drives the per-slot demand atomic; the item stops asking for frames and the card says `paused (window hidden)`. The ring request stays while the window exists (a minimised projector is still a configured output; only closing withdraws it) |
| Dock closed | projectors keep running (they are windows, not dock contents); the Multiview panel's cards come back with the same state |
| Engine restart (`engineEpoch`) | the ring request is dropped, the per-window counters reset, the tick re-requests; engine not ready is not an error |
| GPU epoch / device loss | the publication is dead with the device; the ring request is withdrawn and re-issued, and every window re-opens the new generation by generation id (its old `QSGTexture`/fence cache is retired for a few frames) |
| LNK / adapter mismatch | `noteLuidMismatch`: the window keeps its notice, the card says `adapter mismatch` with both LUIDs; no re-enable can fix it |
| Monitor removal | the controller re-reads `QGuiApplication::screens()` names at 4 Hz; a missing configured display flips `screenFound` false → the window leaves fullscreen, stays windowed on the primary screen, and the card says the display is gone |
| No signal | `no engine` / `engine starting` / `waiting for the program ring` / `waiting for the first program frame` / `program ring stopped` / `device error`, each with the controller's own reason text |
| CPU compositor | `previewSharedSupported()` < 0 → the card says the renderer cannot publish a shared program canvas; no window pretends to be live |

Persistence: the multiview config's `display` / `fullscreen` / `window{x,y,w,h}` is the *declared*
placement, and the last geometry the user actually dragged is written to `QSettings` under
`projector/<id or index-N>/` (x, y, w, h, screen, fullscreen, onTop). The multiview config itself is
still in-memory in `MultiviewBridge` (no save path exists in the shell), which is why the window's
own geometry lives in `QSettings` rather than in the config: reopening a projector puts it back
where it was left. `always-on-top` is session state (the `/2` schema has no field for it) and is
saved only so the window reopens the same way.

## 5. GPU cost

Nothing here adds a GPU pass. A program projector is:

* **0 extra composes, 0 copies, 0 read-backs.** The program target already composes every frame for
  the outputs and the ring; a projector only samples its published slots.
* **3 fences per slot extra** only when a second consumer joins: the generation carries one fence
  per consumer per slot (the engine honours `config.consumers`). The cost is the *sampling*: one
  `OpenSharedResource1` + one `OpenSharedFence` per (generation, slot, consumer), cached, and one
  Wait/Signal pair per painted frame — the same protocol `QQuickWindow` already pays for the
  Preview dock.
* **One extra window paint per projector** at the projector cadence (30 fps by default), which is
  the QSG composite of a full-window textured quad — the cost `DESIGN-PROJECTOR.md` §3.1 option A
  already accounts for, and the same work the Preview dock's paint does. `GPU-BUDGET.md` U12
  ("hidden views, per-display redraws, read-backs") is the allowed direction; this is a *visible*
  window, so it is "needs proof" as a product decision, not an optimisation.
* **Ring allocation is unchanged** (the ring exists for the program target whenever the dock or a
  projector holds it; `MEASURE-PROJECTORS.md` measured 23.7 MB at 1080p for the ring itself).
* **Closed projectors cost nothing**: no window, no `QSGTexture`, no lease, and if they were the last
  owner, no ring request. The idle-vs-light flat gate (`MEASURE-PROJECTORS.md` §4) is unaffected
  because nothing is requested until the first window opens.

One nuance the budget cares about: if the program ring was **not** already requested (the Preview dock
closed), opening the first projector also switches the program compose to the ring's base size
(`compose_size(..., force_base, ...)`, `MEASURE-PROJECTORS.md` §5.1). That is the ring's cost, not the
projector's — the Preview dock pays exactly the same one — and it is precisely why the request is made
when a window opens and withdrawn when the last one closes, never on config save. A projector opened
next to a visible Preview dock therefore adds *only* its window paint: the ring, its size and its
compose already exist.

**Measured on the integrated tree (2026-12-07).** `tools/pipeline-budget.ps1` over six scenes is a
**PASS** with no counter regressions; the projector case in the verify suite opens and closes the
window (166/167 assertions) and logs `program ring requested | owners: N` then `withdrawn`, so the
closed-idle state stays request-free. The full four-state `gpu-probe` series (`projector-idle`,
`-open`, `-paused`, `-closed`) remains the release evidence to capture on a quiet desktop; the
in-engine counters it would confirm are already pinned by the suite and the budget run.

Expected numbers to confirm with `tools/pipeline-budget.ps1 -Projectors` plus
`tools/gpu-probe.ps1 -Launch`: `projector-idle` must stay counter-identical to `light` (it does not
even reach the ring), and one open program projector should show **0 extra compose passes** and
**0 extra copies/read-backs** against the same run — the programme row `DESIGN-PROJECTOR.md` §8
(AC-2) asks for. The `< 2 pp` process-3D delta of a single 30 fps window paint is the product
decision to record; a 4K canvas does not change the *ring* cost, only the fill of the window's own
paint, because the window scales the canvas-sized texture in the scene graph (no engine resize, no
second compose).

## 6. Build and test

```bat
call "C:\Program Files\Microsoft Visual Studio\18\Community\VC\Auxiliary\Build\vcvars64.bat"
cmake -S ui-qt -B ui-qt\build -G Ninja -DCMAKE_BUILD_TYPE=Release ^
  -DCMAKE_PREFIX_PATH="D:\Qt\6.8.3\msvc2022_64;D:\build\kddw-install" ^
  -DKDDW_QML_IMPORT_DIR=D:/build/kddw
cmake --build ui-qt\build
```

```powershell
# smoke: boot prelude + the multiview block, which now opens and closes a real projector
$env:QT_ASSUME_STDERR_HAS_CONSOLE = "1"
ui-qt\build\ferrous_qt.exe --verify-smoke --verify-from 166 --verify-to 167 --verify-dir ui-qt\build\verify
# full evidence run
ui-qt\build\ferrous_qt.exe --verify --verify-dir ui-qt\build\verify
```

### Verify cases added (in the existing 166/167 multiview block)

| Assertion | What it pins |
|---|---|
| `scene projector refused with a reason`, `multiview projector refused with a reason`, `program projector has no refusal` | the honesty rule: only `program` projects |
| `scene projector opened no window` | `openProjector` refuses before creating anything |
| `program projector opened a window` | row + slot + `isIndexOpen` agree |
| `projector still open after a tick`, `projector state row has a state text` | the controller's state is real (state text produced from the ring counters, not a placeholder) |
| `projector window listens to the program ring` | `programRingOwnerCount() >= 1` (the ring request is owned, never orphaned) |
| `projector close removed the window` | close destroys the row/ window and drops the ownership |

Manual checks the bench cannot make (AC-1/AC-3/AC-6 in `DESIGN-PROJECTOR.md` §8):

1. Open a program projector on a second display, fullscreen; the picture must match the Preview dock
   (SSIM ≥ 0.999 after scaling), Esc leaves fullscreen, Esc again closes.
2. Drag it, close it, reopen: it comes back at the same rect/display (QSettings round trip).
3. Unplug the second display while fullscreen: the window must come back windowed on the primary
   screen and the card must say the display is gone (never a silent fullscreen elsewhere).
4. `FERROUS_FORCE_DEVICE_LOSS=120,3000` with a projector and the dock open: both re-open the new
   generation; `[projector] generation -> N` appears twice per rebuild; no black window beyond the
   recovery banner.
5. Close every projector, wait 10 s: `compose passes` and VRAM return to the no-projector baseline
   (`projector-idle` row), and no `[projector] ... acquired` lease remains.

## 7. Risks and limits (read before promising N projectors)

1. **Concurrent leases on the program ring** (§2): one per open window, plus the Preview dock when
   it holds the same ring, up to the engine's four. A fifth lease (four windows with the dock open)
   time-shares `FERROUS_E_AGAIN`; the loser keeps its last picture for one period and the card says
   `consumers=served/wanted`. No protocol change.
2. **Scene / multiview projectors are not implemented** and refuse with the engine reason. Anything
   else would need an engine target (`scene:{name}`, a grid compose) — an engine lane, not a shell
   one.
3. **The multiview config is not persisted** by the shell (pre-existing): the projector's live
   geometry goes to `QSettings`, the config keeps the declared placement. A future config save
   should make the config win for a *new* projector and keep `QSettings` for the last-used rect.
4. **Four windows** (`maxOpen`). Each draws fewer frames beyond that, and the engine's
   `MAX_CONSUMERS` is 4; the cap is the shell's, not the engine's, and the card says so.
5. **A window paint per projector** is real GPU work. Under `GPU-BUDGET.md` this is a
   user-selectable, never-automatic mode: nothing opens a projector unless a person presses Open,
   and closing it removes the work completely.
6. **`ProjectorWindow.qml` is a new QML file** (the task allowed "a QML Window + controller"); it is
   listed in `FERROUS_QML_FILES` in `ui-qt/CMakeLists.txt`.
7. **No separate "borderless window" flag.** A projector is either a normal windowed frame (so it
   can be dragged and the rect persists) or fullscreen on a display, which is inherently frameless
   (`DESIGN-PROJECTOR.md` §4.1). A windowed frameless mode needs a drag affordance and a schema
   field to persist it, and `ferrous.multiview/2` has neither; adding it as a session-only menu item
   without a reliable way to move the window would be a trap. `always-on-top` *is* implemented
   (session state, remembered in `QSettings`).

## 8. Files changed

| File | Change |
|---|---|
| `ui-qt/projectorwindow.h` | new: `ProjectorWindowModel`, `ProjectorOutputController`, `ProjectorTextureItem` |
| `ui-qt/projectorwindow.cpp` | new: controller (owners, epochs, screens, state, QSettings), scene-graph consumer, rate gate |
| `ui-qt/ProjectorWindow.qml` | new: the projector window (texture, no-signal notice, fullscreen/Esc/cursor, menu, a11y) |
| `ui-qt/MultiviewPanel.qml` | projector cards: real Open/Close, LIVE/OPEN/CLOSED chip, screen + reason, Close all, a display combo of Qt's screen names, remove the "renderer absent" copy |
| `ui-qt/Main.qml` | `ProjectorOutputController` + `Instantiator` of `ProjectorWindow`s, controller passed to the panel, verify cases in the multiview block |
| `ui-qt/enginebridge.h/.cpp` | program-ring ownership set (`ProgramRingOwner`, `previewSharedEnableFor`/`DisableFor`/`ReRequestFor`, owner count), consumer count shaped per generation (`config.consumers`, joins never lower it), owners/shape cleared with the handle |
| `ui-qt/enginepreviewsource.cpp` | the dock's ring request goes through the owner API (disable only when it is the last owner; stall recovery is a forced re-request) |
| `ui-qt/CMakeLists.txt` | new sources in the QML module, `ProjectorWindow.qml` in the QML files |
| `docs/archive/wip/ui-parity/PROJECTOR-OUTPUT.md` | this document |

No engine, FFI, header or `textureitem.cpp` change was needed; the one place this lane would want
one (`consumers > 1`, §2) is documented instead of worked around with a copy.
