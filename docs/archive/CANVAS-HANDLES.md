# Canvas handles

**Status:** implemented, unit-tested, and wired into `app/src/app.rs::canvas_pane` for both
canvases (press, move, release, Escape and painting). This note keeps the model and the numbers;
§7 is the hook that landed, and its line numbers drift. The implementation folds the two gesture
states into one `DragKind::{Move, Handles}` enum inside the existing `Drag` field, so exactly one
state can be live.

**Read with:** [`CANVAS-DRAG.md`](CANVAS-DRAG.md) (the move half of the same editor; this module
reuses its `Guide`/`GuideKind`/`Axis`/`CanvasKind`), `docs/archive/wip/ui-parity/CANVAS-EDITING.md` and
`ui-qt/CanvasEditor.qml` (the Qt overlay these semantics come from).

---

## 1. The model

The box is always the **unrotated** `Transform` box in canvas pixels: position `(x, y)`, size
`Transform::output_size(src)`, rotated by `rotation` about its centre. [`box_rect`] builds it.
Handles are placed in that box's own frame and then rotated, so a rotated item's grips sit on its
visible edges; hit-testing is done in canvas space against those rotated centres.

| type | what it is |
| --- | --- |
| `HandleKind` | `N, NE, E, SE, S, SW, W, NW, Rotate`. Index order is also the deterministic tie-break order. |
| `HandleHit` | one grip: `kind`, `center` (canvas px, rotated), `radius` (grab, canvas px), `half` (drawn half-side, canvas px), `enabled`. |
| `handles(rect, view_scale)` | the nine grips for an unrotated box. |
| `handles_rotated(rect, rotation, view_scale)` | the same for a rotated box (`Resize` mode). |
| `handles_for(rect, rotation, view_scale, mode)` | the full form; `Crop` disables the rotate knob. |
| `handle_at(rect, rotation, view_scale, mode, pointer)` | `handles_for` + `hit_test` in one call. |
| `hit_test(hits, pointer)` | rotate knob → corners → edges; nearest within a class; lower kind index on an exact tie. |
| `edges_collapsed(rect, view_scale)` | whether the edge grips were dropped. |
| `HandleDrag` | one resize/rotate/crop gesture: `update(pointer)`, `current_transform()`, `commit()`, `cancel()`. |
| `wrap_degrees`, `cursor` | the ±180 wrap and the rotation-aware `CursorIcon` mapping. |

**Hit test priority.** The rotate knob is checked before the corners, and the corners before the
edges, so the knob can never be stolen by the N grip under it and a corner wins over the edge it
shares. Within one class the nearest grip wins; an exact tie goes to the lower `HandleKind::index`
(N before E, NE before SE, …), so two runs on the same input are identical.

**Nothing overlaps.** Hit radii are circles of `HANDLE_HIT_SCREEN_PX` (10 screen px), clamped to
half the box's shorter side. Below `MIN_EDGE_SCREEN_PX` (**40 screen px**, the box's shorter drawn
side) the four edge grips are dropped and only the four corners (and the rotate knob) remain. 40 px
is exactly `4 × 10`: at that size an edge grip and the corner next to it are two radii apart, and
the corner grips themselves are at least two radii apart, so no point is inside two grips. A point
on a shared boundary belongs to neither (strict `<`), which keeps the priority rules from ever
having to resolve an overlap.

**Rotate knob.** `ROTATE_GAP_SCREEN_PX` (22 px) above the top-middle, along the box's own "up"
axis, with a stem from the N grip. It keeps the same 10 px grab radius; 22 > 2 × 10, so it cannot
overlap N either.

## 2. The numbers

| constant | value | meaning |
| --- | --- | --- |
| `HANDLE_SCREEN_PX` | 8 | drawn square side, screen px |
| `HANDLE_HIT_SCREEN_PX` | 10 | grab radius, screen px (the old `handle_size`) |
| `ROTATE_GAP_SCREEN_PX` | 22 | knob offset above the top edge |
| `MIN_EDGE_SCREEN_PX` | 40 | below this drawn size, corners only |
| `MIN_SCALE` / `MAX_SCALE` | 0.01 / 16 | resize limits, the Qt overlay's values |
| `CROP_MIN_KEEP_PX` | 1 | source pixels that must survive a crop |
| `ROTATE_SNAP_DEG` | 15 | Shift rotation detent |
| rotation otherwise | 0.1° | display and commit precision |

All screen-px constants are divided by the pane's view scale (`scale` in `canvas_pane`), the same
convention as `canvas_drag::canvas_threshold`. A half-size preview has the same hand-feel as a
full-size one.

## 3. Modes and modifiers

- **Resize** (default): anchor the opposite edge/corner. An edge handle moves one side; a corner
  moves two. The anchor is the canvas point of fraction `(1-fx, 1-fy)` and it does not move.
- **Crop** (the caller's crop mode): the same eight grips move crop insets instead. A corner crops
  both of its edges; an edge crops one. The rotate knob is hidden. The caller chooses the mode:
  today's `app.rs` uses Alt-held for handle crop, so `mode = if alt { Crop } else { Resize }`
  reproduces current behaviour; Qt uses a persistent `C` toggle, which is the parity target.
- **Shift** locks the press-time aspect ratio while resizing (with both axes live the axis that
  moved more drives; with one live axis the other follows so an edge grows symmetrically). While
  rotating, Shift snaps to 15°.
- **Alt** is not read by this module. On a move gesture it means "no snapping"
  (`canvas_drag::DragState::alt_disables_snap`); a handle press is a different gesture, so there is
  no conflict.
- Crop mode does not disable moving: a press on the body still goes to `canvas_drag`.

Two caller-side rules from the Qt overlay: only offer grips for an item with a reported source
size (`box_rect` would be zero-sized and every grip comes back disabled), and do not offer rotate or
crop for a group (`SourceConfig::Group`, the overlay's `canRotate`/`canCrop`). This module works on
a `Transform` and cannot see either, so it leaves both to the caller.

## 4. The gestures

- **Resize** works in the box's own axes. The pointer is projected onto the box's local x/y through
  the anchor; the new width/height are `(pointer - anchor) · axis`, clamped to
  `[base × min_scale, base × max_scale]` (base = source minus crop). Negative sizes (dragging past
  the anchor) clamp to the minimum, so the box never flips. The new centre is the anchor plus half
  the new size along the box axes, then `x = cx - w/2`, `y = cy - h/2`; `scale_x/scale_y` are
  `w/base_w`, `h/base_h`.
- **Rotate** takes the angle of the pointer about the box centre, relative to the press angle, adds
  it to the press-time rotation (shortest way round), rounds to 0.1° (or 15° with Shift), and wraps
  into `[-180, 180)`. A drag across 180° therefore reads -179°, not 181°, and 360° reads 0.
- **Crop** un-rotates the pointer with `Transform::to_local`, so a rotated item crops along its own
  edges. The delta is divided by the scale to reach **source pixels**; west/north add to the inset,
  east/south subtract. Insets are rounded, clamped to `[0, src - 1 - opposite]`, and at least one
  source pixel always remains, so the crop can neither invert nor exceed the source. A left/top
  crop also shifts `x`/`y` by `(new - old) * scale`, keeping the kept picture where it was (OBS and
  the Qt overlay both do this).

## 5. One commit, Escape

`update` recomputes the whole candidate transform from the press-time transform every frame, so
there is no accumulated drift. `current_transform()` is exactly what `commit()` writes:

- `x`/`y`: whole canvas pixels on the program canvas, fractional on the vertical canvas (the same
  rule as `canvas_drag`);
- `scale_x`/`scale_y`: four decimals, clamped to the scale limits;
- `rotation`: 0.1°, wrapped to `[-180, 180)`;
- `crop`: integers (the field is `u32`), already clamped.

`commit()` returns `Some(Transform)` once, and `None` on a second call, after `cancel()`, or when
the candidate rounds back to the press-time transform (a twitch smaller than the quantum). The
caller writes the whole transform, so there is no partial-update path. `cancel()` restores the
press-time transform and clears the feedback; `history_tick` already treats `pointer.any_down()` as
busy, so the whole gesture is one undo step.

## 6. Feedback

The line guides are the same `canvas_drag::Guide` (built from `SnapTarget`), drawn as 1 px lines:

- **crop**: the two edges the grip moves, as canvas-axis lines, labelled `Crop left` / `Crop right`
  / `Crop top` / `Crop bottom`. Only for an unrotated box — a rotated box's crop edges are not
  canvas-axis lines; the inset text still shows.
- **rotate**: no line guide; `label()` is the angle, e.g. `45.0°`, for the painter to place next to
  the knob.
- **resize**: no guides or label; the box outline is the feedback.

`cursor(kind, mode, rotation)` gives the pointer cursor, rotating the eight resize cursors in 45°
steps (`ResizeHorizontal` → `ResizeNwSe` → `ResizeVertical` → `ResizeNeSw`), `Crosshair` in crop
mode and `Alias` on the rotate knob — the Qt overlay's `handleCursor`.

## 7. Wiring it into `app.rs` (the hook)

Line numbers are from this tree and drift; the symbol names are the anchors. Everything lives in
`FerrousApp::canvas_pane` except the field, and the implementation keeps one `Drag` whose
`DragKind` is either `Move` or `Handles` rather than two optional states.

### 7.1 State

```rust
// FerrousApp, next to the existing `drag: Option<Drag>`:
handle_drag: Option<crate::canvas_handles::HandleDrag>,
```

Initialise to `None` in `FerrousApp::starting` next to `drag: None`.

### 7.2 Press — inside `resp.drag_started()` (~line 6277)

The existing code first tests the rotation knob, then the eight handles of the selected item, then
falls through to the item hit test. Replace those two branches with one `handle_at` call. The
press position is already `cp = to_canvas(p)`; `scale`, `cw`/`ch`, `vert` and `layout_of` exist.

```rust
// Handle press wins over moving. Only the selected, unlocked, sized item has grips.
let grabbed = self.selected.and_then(|id| {
    let it = self.edit_scene().items.iter().find(|i| i.id == id)?;
    if it.locked {
        return None;
    }
    let ((w, h), _) = self.engine.source_info(id)?;
    let (t, visible) = self.layout_of(vert, it, (w, h));
    if !visible {
        return None;
    }
    let mode = if crop_mode {
        canvas_handles::HandleMode::Crop
    } else {
        canvas_handles::HandleMode::Resize
    };
    let box_rect = canvas_handles::box_rect(&t, (w, h));
    canvas_handles::handle_at(box_rect, t.rotation, scale, mode, cp).map(|h| (id, h, mode, t, (w, h)))
});
if let Some((id, handle, mode, t, src)) = grabbed {
    self.drag = Some(Drag {
        id,
        mode: DragMode::Handle(handle.fraction()), // keeps the Drag record
        start_pointer: cp,
        start: t,
        src_size: src,
        vert,
    });
    self.handle_drag = Some(crate::canvas_handles::HandleDrag::new(
        handle,
        mode,
        cp,
        t,
        src,
        if vert {
            canvas_drag::CanvasKind::Vertical
        } else {
            canvas_drag::CanvasKind::Program
        },
    ));
} else if let Some(it) = hit(cp) {
    // ... the existing move-start path ...
}
```

The `Drag` record stays because `drag_stopped` and the per-frame loop use its `id`, `src_size` and
`vert`; its `DragMode::Handle` variant is still a useful tag but its body is no longer used. Keep
the existing `selected_item.filter(...)` guard around this block: a press on a *different* source
that lies outside the selected one belongs to that source, not to a handle of the selection.

### 7.3 Each move — the block at ~line 6345

Handle gestures take precedence; the `canvas_drag` move path only runs when there is no
`handle_drag`.

```rust
let handled = self.handle_drag.as_mut().map(|d| {
    d.shift_held = ui.input(|i| i.modifiers.shift);
    d.update(cp);
    d.current_transform()
});
if let Some(t) = handled {
    self.set_layout(vert, id, src, |tf| *tf = t);
} else {
    // ... the existing DragMode::Move arm, now backed by canvas_drag::DragState ...
}
```

A single-gesture rule: at most one of `handle_drag` and `canvas_drag` is `Some` at a time. Press
sets one and clears the other; `drag_stopped` / Escape take both.

### 7.4 Commit once — `resp.drag_stopped()` (~line 6411)

```rust
if resp.drag_stopped() && self.drag.as_ref().is_some_and(|d| d.vert == vert) {
    let ended = self.drag.take();
    if let Some(mut d) = self.handle_drag.take() {
        if let Some(t) = d.commit() {
            if let Some(drag) = ended {
                self.set_layout(drag.vert, drag.id, drag.src_size, |tf| *tf = t);
            }
        }
    } else if let Some(mut d) = self.canvas_drag.take() {
        if let (Some(delta), Some(drag)) = (d.commit(), ended) {
            let mut t = d.original();
            delta.apply(&mut t);
            self.set_layout(drag.vert, drag.id, drag.src_size, |tf| *tf = t);
        }
    }
}
```

### 7.5 Escape

```rust
if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
    if let Some(mut d) = self.handle_drag.take() {
        d.cancel();
        let t = d.original();
        if let Some(drag) = self.drag.take() {
            self.set_layout(drag.vert, drag.id, drag.src_size, |tf| *tf = t);
        }
    }
}
```

Only fires while a gesture is live, so it cannot eat Escape from a menu or a fullscreen projector.

### 7.6 Painting and hover

```rust
if let Some(d) = self.handle_drag.as_ref() {
    for g in d.guides() {
        let [a, b] = g.screen_line(rect, scale);
        painter.line_segment([a, b], Stroke::new(1.0, theme::accent()));
    }
    if let Some(text) = d.label() {
        painter.text(
            handles_last_knob, // the Rotate hit's centre in screen space
            Align2::LEFT_BOTTOM,
            text,
            egui::FontId::proportional(11.0),
            theme::accent(),
        );
    }
}

// Grips themselves: paint `d.half`-sized squares at `d.center`, and on hover:
if let Some(h) = ...handle_at(...) {
    ui.ctx().set_cursor_icon(canvas_handles::cursor(h, mode, t.rotation));
}
```

After the hook, `HANDLES` and `handle_cursor` at the top of `app.rs` are unused (the mapping now
lives in `canvas_handles::cursor`), and the old `DragMode::Handle`/`Rotate` bodies and the rotation
knob drawing in `canvas_pane` can be removed in the same change.

### 7.7 How it composes with `canvas_drag`

- **A press on a grip of the selected item** → `HandleDrag` (resize, crop or rotate).
- **A press anywhere else on an item** → `canvas_drag::DragState` (move + snap). Handles are only
  offered for the selected item, so an unselected item can never eat the drag.
- **Rotate knob vs N grip**: the knob is checked first inside `handle_at`.
- **Crop vs resize**: one mode per gesture, decided at press; flipping the crop toggle mid-drag
  ends the gesture (the caller should call `cancel()` or `commit()` when the toggle changes, as the
  Qt overlay does in `onCropModeChanged`).
- Both modules write a whole `Transform`/delta at the end of the gesture; neither writes the scene
  from `update`, so history sees one edit per gesture either way.

## 8. Tests

`cargo test -p ferrous canvas_handles` covers: every handle's resize against its anchored
edge/corner; edge vs corner movement; minimum-scale clamping without inversion; Shift aspect lock
on a corner and on an edge; rotation snapping (44° → 45°) and the 0/±180 wrap; crop in source
pixels with the position compensation; crop divided by the scale; crop clamping (no inversion, no
exceeding the source); grip positions and hit priorities (rotate → corner → edge); the small-size
collapse and pairwise non-overlap; one commit per gesture and Escape; program whole pixels vs
vertical fractions; crop feedback labels/guides; the rotation-aware cursors; a rotated resize
keeping its anchor; and the hit radius at a half-scale view.
