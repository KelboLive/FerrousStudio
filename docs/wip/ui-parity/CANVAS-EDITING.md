# Canvas direct editing — horizontal and vertical

Owner directive (2026-12-07): preview-canvas direct editing must exist for **both** canvases, not
just the 16:9 program. This closes the egui parity item "drag/resize/8 handles/rotate/crop/snapping"
(`docs/QT-UI-INVENTORY.md`, KNOWN-ISSUES KI-03) on both surfaces.

## Surfaces

| Surface | Today | Target |
|---|---|---|
| Program preview (`PreviewPanel.qml`) | read-only picture; transform is numeric in Properties | selection rectangle over the program picture, drag move, 8 resize handles, rotation handle, crop mode, snapping guides, keyboard nudge |
| Vertical canvas (`VerticalPanel.qml`) | boxes select and drag-move; the 8 handles are drawn but inert; resize/rotate/crop are numeric fields | the same gestures against the scene's vertical placements, staged in the plan like every other vertical edit |

One shared component, `ui-qt/CanvasEditor.qml`, drives both overlays: it owns hit-testing, handles,
snapping and guide drawing, and emits committed values through callbacks. The surfaces own their
model and their write path, because they differ:

- **Program**: the active scene's `engineBridge.sources` transform (`x`, `y`, `scale_x`, `scale_y`,
  `rotation`, `crop`). A committed gesture patches only the fields it changed:
  `engineBridge.updateSourceJson(id, '{"transform":{...}}')`. The engine documents `transform` as a
  patch and leaves missing fields unchanged (`crates/ferrous-ffi/src/scenes.rs:42`). One queued
  mutation per gesture end, never per mouse move.
- **Vertical**: `verticalBridge.setPlacementPosition/Scale/Rotation/Crop`, which stage the plan and
  keep the existing Apply/Revert contract. No live engine write until Apply.

## Gestures

- **Select**: click the picture picks the topmost visible, unlocked item under the cursor
  (program), or the placement box (vertical). Selection is shared with the Sources tree on the
  program surface (`Main.qml` `selectedSourceId`).
- **Move**: drag inside the box, snapped to the canvas edges/centre and every other item's
  edges/centres; guides draw on the snap axes. `Alt` disables snapping. Position is integer canvas
  pixels on the program; the vertical plan keeps its float precision.
- **Resize**: 8 handles. Corner drag scales both axes, edge drag one; `Shift` locks the starting
  aspect. The anchor is the opposite corner/edge, so the box grows away from the pointer like the
  mockups' vertical handles.
- **Rotate**: a handle above the box, rotation about the box centre; `Shift` snaps to 15°,
  otherwise 0.1°. Rotation on a group is refused by the engine and the handle is disabled for
  groups (`groups.rs:374`).
- **Crop**: a crop mode (key `C` or the chip) turns the box into the source's crop rect; edge drags
  change left/top/right/bottom in source pixels, clamped to the media, and corner drags stay
  inside. Crop on a group is refused; the mode is disabled with the engine reason.
- **Keyboard**: arrows nudge 1 px (`Shift` 10 px), `Alt+Left/Right` rotate, `+`/`-` scale, `Esc`
  deselects (and cancels an in-progress gesture), `Tab` reaches every handle. Handles announce
  name and value (`Move`, `Resize bottom-right`, `Rotate`, `Crop left`).
- **Cursors**: move, the eight resize directions, rotate, and crop, through `HoverHandler`s.

## Mapping and geometry

The canvas is the engine's pixel space: `engineBridge.canvasSize()` for the program, the vertical
plan's canvas for the vertical surface. The view rect is the aspect-correct letterbox of the live
picture; `fitScale = view.width / canvas.width`. Handles are drawn in view space but every committed
value is converted back to canvas/source pixels. A rotated item is hit-tested by inverse-rotating
the pointer about the box centre, and its handles are drawn rotated with it. Crop-aware bounds use
the source's stored size; an item with no known size keeps position-only editing (its handles stay
hidden, as the vertical canvas does today).

## Rules

- Never write per frame: gestures accumulate locally and commit on release/keypress debounce.
- No GPU pass, no read-back, no timer loop: the overlay is 2D items over the existing texture.
- Locked sources are not editable; hidden sources are not hit-testable. Groups move and scale only.
- The program overlay is hidden while the Preview shows the Vertical frame or Studio Mode's second
  pane, and while a modal dialog is open; the vertical overlay follows the vertical canvas.
- No engine/ABI change is required; if the program patch needs one helper, it goes in
  `EngineBridge` (JSON only).

## Evidence

- Verify: add cases for both surfaces — select by click, move by one drag (program: the engine's
  read-back collection shows the new x/y; vertical: the plan's placement and the saved JSON), snap
  guide visible, rotate value, crop value, keyboard nudge, group/locked refusal.
- Captures: `canvas-edit-program.png`, `canvas-edit-vertical.png` at 1440x860 in Graphite plus one
  other theme.
- A11y: handle stops are named; the focus chain count is re-measured.
- Post-check: `qmlformat`, full `--verify`, and `pipeline-budget` (must stay counter-identical).
