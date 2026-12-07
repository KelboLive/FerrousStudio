# Source projector (one item, its own window)

Status: **implemented, not yet built or run** by the authoring session (sandbox had no cmake and no
`ferrous_qt.exe`; QML was syntax-checked with `qmlformat`). Everything below is either the code that
landed, an engine fact with a file reference, or a step the integrating session is meant to run.
**Base:** `ui/modern-shell`.
**Read with:** [`DESIGN-PROJECTOR.md`](../../DESIGN-PROJECTOR.md) §1.3/§10.3,
[`PROJECTOR-OUTPUT.md`](PROJECTOR-OUTPUT.md) (the program projector this sits beside),
[`QT-UI-INVENTORY.md`](../../QT-UI-INVENTORY.md) ("Source projector … Absent"),
[`QT-ENGINE-ABI.md`](../../QT-ENGINE-ABI.md), [`GPU-BUDGET.md`](../../GPU-BUDGET.md) §3.

---

## 1. What it is

The Qt shell's counterpart of the egui source projector (`app/src/app.rs`,
`source_projector_window`): a top-level window showing **one scene item on its own**, no scene around
it, with the black bars, the no-signal notice, Esc, and a hidden cursor in fullscreen.

The render half already existed in the engine and is unchanged:

```
engine render loop (ferrous-engine/src/lib.rs)
----------------------------------------------
shared.source_watch = Some(id)            <- Engine::watch_source(Some(id))
  every ~33 ms, while set:
    item = the scene item with that id
    compose that item ALONE, at its own size, shrunk to fit the canvas
    cut w x h out of the canvas, BGRA -> RGBA per pixel
    shared.source_view = PreviewFrame { width, height, rgba, serial }
                                       |
                                       v   (CPU)
shell (ui-qt/sourceprojectorwindow.cpp)
----------------------------------------------
SourceProjectorController  (QML singleton, GUI thread)
  open(sourceId, name, screen, fullscreen, x, y, w, h)
    ferrous_engine_watch_source(handle, sourceId)      <- new ABI call
  close() / destructor / window hidden
    ferrous_engine_watch_source(handle, 0)
  SourceProjectorItem  (30 fps QTimer, GUI thread)
    ferrous_engine_source_view(handle, &w, &h, &serial, buf, cap, &written)
      copies straight into the item's QImage (RGBA8888)
    update()  ->  updatePaintNode (render thread)
      QSGTexture from the QImage, drawn aspect-fit and centred
```

There is **no shared ring** for this target. `DESIGN-PROJECTOR.md` §10.3 recommends exactly that for
v1, and `ferrous-ffi/src/preview.rs::parse_target` accepts only `program`/`preview`/`vertical`, so
there is no target a source projector could acquire. The picture is CPU RGBA; the window uploads it
once per received frame.

## 2. One source at a time (the engine's limit, stated in the UI)

`Engine::watch_source` holds a **single** `Option<u64>` (`crates/ferrous-engine/src/lib.rs`,
`shared.source_watch`), and setting a different id clears the last picture. The shell therefore owns
exactly one window:

| Action | Result |
|---|---|
| Open source A | window created, watch set to A |
| Open source B while A is open | **the same window** moves to B (it keeps its screen and rect), the watch is re-issued for B, and `reason` says "<B> replaced <A>: the engine composes one watched source at a time" |
| Open A again | the existing window is raised/focused; no new watch call |
| Close / Esc (windowed) / window destroyed | watch cleared (`watch_source(0)`), window deleted |
| Window minimised or hidden | watch cleared, so the engine stops composing; showing it again re-issues the watch |
| Engine re-probe (`--verify`, Re-scan) | the epoch changes, the watch is re-issued on the open source |

The panel disables a row's key only when the controller says why (`openRefusal`), so the disabled
state and its tooltip are one string, not two guesses.

## 3. Cost accounting (`GPU-BUDGET.md` needs this table)

Per **watched** frame (about 30 fps, hard-coded 33 ms in the engine loop), **only while a window is
open and on screen**:

| Work | Where | Notes |
|---|---|---|
| 1 compose of a one-item scene **at canvas size** | engine compositor (GPU or CPU) | `compose_nested` composes the same base canvas as the program; the item is scaled to fit, then a `w x h` crop is taken. It shares the program compositor, so it drains the program pipeline for that frame (`PERFORMANCE-AUDIT.md`, U12) |
| 1 canvas read-back | engine | the crop comes out of the compositor's CPU frame (`f.data`) |
| `w x h` BGRA→RGBA conversion | engine, per pixel | `PreviewFrame.rgba`, one `Vec` allocated per published frame |
| 1 RGBA copy into the caller's buffer | FFI | `ptr::copy_nonoverlapping`, no allocation |
| 1 QImage → QSGTexture upload | Qt, render thread | one new `QSGTexture` per received frame (QSGTexture has no public in-place image update); the previous one is retired for 3 frames |

While **no window is open** (or the window is hidden): **0 composes, 0 read-backs, 0 copies, no
timer** — `watch_source(0)` is the only call, and the item's tick returns before touching the FFI if
the window is not visible. A build without this feature is byte-identical on this path because
`source_watch` stays `None` (`lib.rs`, the `if let Some(id) = watch` guard).

Honest limits:

* The compose is **canvas-sized**, not item-sized (the engine places the item at its own size inside
  the canvas and cuts it out), so at a 4K canvas the watch costs a 4K compose + read-back every
  33 ms while open. That is the egui path's cost, inherited, not invented here.
* Only one watch exists, so two source projectors cannot both be live. That is stated in the window,
  the panel and §2 rather than faked.
* The upload is one texture creation per frame. It is CPU→GPU at the item's own resolution, not the
  window size, so a 320×180 source costs 320×180.
* The window's own read tick is 30 fps (`FERROUS_SOURCE_PROJECTOR_FPS` overrides it, 1–120). It can
  only copy a picture the engine published at its own 33 ms cadence, so a faster tick re-reads the
  same serial for `FERROUS_E_AGAIN` and does nothing.

## 4. FFI (additive, no ABI bump)

`crates/ferrous-ffi/src/engine.rs`, exported through `crates/ferrous-ffi/src/lib.rs`:

```c
/* Compose one scene item alone, ~30 fps. 0 clears the watch.
   FERROUS_E_INVALID (null handle), FERROUS_E_NOT_RUNNING (no engine),
   FERROUS_E_AGAIN / FERROUS_E_BUSY (starting / a synchronous command holds the engine). */
FerrousCode ferrous_engine_watch_source(FerrousEngine *handle, uint64_t source_id);

/* Copy the watched item's newest RGBA8 picture into the caller's buffer.
   width/height/serial/written are mandatory.
   out = NULL with capacity = 0  -> size query: OK, width/height/serial filled, written = 0.
   serial is in/out: pass the serial you already hold; same serial -> FERROUS_E_AGAIN.
   capacity < width*height*4     -> FERROUS_E_INVALID, size filled, nothing copied.
   OK                            -> written = bytes copied, serial updated. */
FerrousCode ferrous_engine_source_view(FerrousEngine *handle,
                                       uint32_t *width, uint32_t *height, uint64_t *serial,
                                       uint8_t *out, uint32_t capacity, uint32_t *written);
```

Ownership: **the caller supplies the buffer**; the ABI never returns or keeps a pointer into the
engine across calls, so the buffer may be reused for every frame. The FFI holds the engine lock only
to clone the `Arc<PreviewFrame>`; the copy happens outside it. Rust allocates nothing per call.

`include/ferrous.h` is generated: **regenerate it with cbindgen** (`crates/ferrous-ffi/README.md`,
"Regenerate the header"); it was not hand-edited here. The Qt shell does not need the header to
build — it resolves both symbols from the already-loaded DLL the way `MixerBridge` resolves its two
audio exports (`QLibrary::resolve` on `EngineBridge::libraryPath()`, `PreventUnloadHint`), and says
"this ferrous_ffi.dll predates the source projector calls" when they are missing.

Unit tests (`crates/ferrous-ffi/src/engine.rs`, `mod tests`):

| Test | Covers |
|---|---|
| `source_view_and_watch_reject_bad_arguments` | null handle, every null output, a pointer with no capacity, a capacity with no pointer |
| `an_unwatched_source_view_has_no_picture` | nothing watched → `FERROUS_E_AGAIN`, size 0, `written` 0 |
| `watching_and_clearing_round_trips_through_the_ffi` | watch a non-existent id, clear it, still no picture |
| `a_watched_test_pattern_publishes_a_frame_and_copies_it` | a synthetic `test_pattern` item: size query, exact-size copy, `written`, opaque RGBA, same serial → `FERROUS_E_AGAIN`, clear path afterwards. Skips with a message if this compositor cannot deliver a frame in 5 s |

## 5. Files and the build

New:

* `ui-qt/sourceprojectorwindow.h` / `.cpp` — `SourceProjectorController` (`QML_SINGLETON`) and
  `SourceProjectorItem` (`QML_ELEMENT`), with the `QSGSimpleTextureNode` subclass.
* `ui-qt/SourceProjectorWindow.qml` — the window.
* `docs/wip/ui-parity/SOURCE-PROJECTOR.md` — this file.

Changed:

* `crates/ferrous-ffi/src/engine.rs`, `crates/ferrous-ffi/src/lib.rs` — the two exports.
* `ui-qt/MultiviewPanel.qml` — a **SOURCE PROJECTOR** section under the tiles: the active scene's
  items (`engineBridge.sourceRows`, the same list the Sources dock shows, groups excluded), one
  Project/Close key per row, the live state and the reason, and the one-source explanation.
  `Component.onCompleted` hands the controller the engine bridge and a
  `Component { SourceProjectorWindow {} }`; the controller owns the window it builds from that, which
  is why an open projector outlives the dock. **Main.qml is untouched** (another task owns it), so
  there is no new registration there — the controller is a QML singleton and the panel is the only
  place that needs to hand it anything.

`ui-qt/CMakeLists.txt` (owned by another task; add these two lines):

```cmake
    SOURCES
        ...
        # Source projector: SourceProjectorController (QML_SINGLETON) + SourceProjectorItem.
        sourceprojectorwindow.h
        sourceprojectorwindow.cpp
    QML_FILES
        ...
        SourceProjectorWindow.qml      # append to FERROUS_QML_FILES
```

`main.cpp`: **nothing**. No new context property, no new engine call at startup; the controller does
nothing until a panel registers it and a source is opened.

## 6. Smoke / manual steps

```powershell
# QML syntax (the authoring session's only available check)
D:\Qt\6.8.3\msvc2022_64\bin\qmlformat.exe ui-qt\SourceProjectorWindow.qml > $null
```

Then, in a build with the two CMake lines:

1. `Multiview` dock → **SOURCE PROJECTOR**: the active scene's sources are listed. With no sources the
   panel says "The active scene has no sources to project."
2. Project a `test_pattern` (or any Text/Colour/Display row): a 960×540 window appears centred, black
   with the picture aspect-fit; the row flips to **Close** and the chip to LIVE within ~1 s.
   Log lines: `[sourceprojector] FFI watch_source: present | source_view: present`,
   `[sourceprojector] opened | source …`.
3. `FERROUS_PERF_LOG=1`: while the window is open the engine logs one extra compose/read-back per
   ~33 ms; after Close, the counters return to the no-projector baseline within a second.
   (Expected: the watch is cleared on close, not merely idle.)
4. Project a second source without closing the first: the same window switches, the panel's reason
   line reads "… replaced …: the engine composes one watched source at a time", and only one id is
   watched (`report()` shows `source=<new>`).
5. Esc in fullscreen leaves fullscreen; Esc again closes. Double-click toggles fullscreen; the cursor
   is hidden in fullscreen only. Minimise the window: the panel's state reads "paused (window
   hidden)" and the engine stops composing; restore, and it resumes.
6. Close the Multiview dock with a projector open: the window stays up (the controller is a
   singleton), the dock's rows are gone, and reopening the dock shows the open source.
7. Delete the source while its projector is open (Sources dock): the picture stops, the window shows
   "waiting for the source picture" with the reason, and no crash (`source_view` answers
   `FERROUS_E_AGAIN`; the engine never finds the item to compose).
8. Re-scan the engine from the status bar: the projector re-issues the watch
   (`[sourceprojector] engine epoch -> …`) and recovers by itself.

Not covered: `--verify` cases. The verify harness lives in `ui-qt/main.cpp`, which this change may
not edit; the steps above are the manual equivalent, and the `report()` line is what a verify case
would assert on.
