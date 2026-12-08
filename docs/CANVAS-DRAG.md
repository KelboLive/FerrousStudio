# Canvas drag and snap

**Status:** implemented, unit-tested, and wired into `app/src/app.rs::canvas_pane` for both
canvases (press, move, release, Escape and painting). This note keeps the model and the numbers;
§7 is the hook that landed, and its line numbers drift.

**Read with:** [`DESIGN-SOURCE-EDITOR.md`](DESIGN-SOURCE-EDITOR.md), `CLAUDE.md` (the app is in soft
maintenance; this is a parity/quality fix, not a new panel).

---

## 1. The model

Everything is in **canvas units** — the space of `ferrous_core::Transform` (`x`, `y`, `scale_x`,
`scale_y`, `crop`, `rotation`). The pane converts screen pixels with its view scale before calling
in and back for painting. The module owns no `egui::Context`, no texture and no scene, so
`cargo test -p ferrous canvas_drag` is a pure unit test (14 cases, no UI).

| type | what it is |
| --- | --- |
| `SnapTarget` | one candidate line: `axis`, `value` (canvas units), `kind`, `label`. |
| `SnapSet` | the targets for **one canvas**: its edges (inset), its centre lines, and every other visible item's six lines. Build per canvas, per frame while dragging. |
| `snap_rect(moving, targets, threshold_canvas)` | snaps a rect; returns `SnapResult { x, y, dx, dy, snapped_x, snapped_y, guides }`. `x`/`y` are the snapped top-left, `dx`/`dy` the applied offset. |
| `Guide` | an active line for the painter: `axis`, `value`, `kind` (`Edge`/`Centre`/`Item`), `label`, plus `screen_line(canvas_rect, scale)`. |
| `DragState` | one move gesture: start pointer, press-time rect, current rect, `alt_disables_snap`, `commit()`, `cancel()`. |
| `DragDelta` | `{ dx, dy }` from `commit()`, with `apply(&mut Transform)` — position only. |
| `CanvasKind` | `Program` (whole-pixel commit) or `Vertical` (fractional). |
| `canvas_threshold(scale)` | the snap distance in canvas units for a pane at `scale` screen px per canvas px. |

`SnapSet::new(canvas: Vec2, inset: f32)` takes the canvas size (`canvas_size()` or
`vertical_size()`), not the pane rect. `inset` is in canvas pixels (a title-safe margin; 0 = the
picture edge) and is clamped to half the shorter side so an edge can never cross the centre.
`SnapSet::add_item(label, bounds)` adds one item's six lines; call it for every **other** visible
item (the one being dragged is excluded by the caller).

`Transform::bounds(src_w, src_h)` is used for the dragging item's rect and for every item target,
so a rotated item snaps by its axis-aligned bounds, exactly like today's `Move` arm. The source
size comes from `engine.source_info(id)`.

## 2. The rules

- **One target per axis.** The nearest line to any of the moving rect's three features (left /
  centre / right, top / centre / bottom) wins on each axis; x and y are independent.
- **The threshold is isotropic:** one f32 for both axes, distances measured in canvas units. It is
  inclusive (`<=`).
- **Ties are deterministic**, in this order: canvas centre, canvas edge, item line, lower value,
  lower moving edge. Two runs on the same input produce bit-identical results, so an item sitting
  exactly between two lines cannot flicker. (No hash iteration, no `f32` sort instability:
  `total_cmp` plus an explicit rank.)
- **A snap never changes which side of the canvas the item is on.** A canvas edge or centre line is
  a side boundary: if applying the snap would move the rect's *centre* across that line, the
  candidate is discarded. An item parked left of the canvas (or left of its centre) stays there for
  the whole drag, even if one of its edges is within threshold of the line. Item-to-item lines are
  not boundaries and may be crossed.
- A zero distance is a snap: the item is already on the line, the guide shows, and nothing moves.

## 3. Thresholds

`SNAP_SCREEN_PX = 8.0`, converted per pane:

```rust
canvas_threshold(scale) = SNAP_SCREEN_PX / scale.max(0.01)
```

`scale` is the same value `canvas_pane` already computes:
`(avail.width() / cw).min(avail.height() / ch).max(0.01)` — **screen px per canvas px**.

| preview width of a 1920 canvas | `scale` | canvas threshold |
| --- | --- | --- |
| 1920 | 1.0 | 8 |
| 960 | 0.5 | 16 |
| 480 | 0.25 | 32 |
| 240 | 0.125 | 64 |

The old inline code used a fixed `12.0` canvas units (6 screen px at half size, 24 at quarter
size). 8 screen px is slightly tighter at 100 % and much more consistent when the Preview dock is
small; it is in the same range as OBS's default. The vertical canvas uses the same screen threshold
with its own `scale`, so the two panes feel identical even though their canvas sizes differ.

## 4. The modifier

**Alt** suspends snapping for as long as it is held. In `canvas_pane` the existing
`let (snap, shift) = ui.input(|i| (!i.modifiers.alt, i.modifiers.shift));` already computes exactly
this for `Move`; feed it to `DragState::alt_disables_snap` (`= !snap`). Alt keeps its other meaning
in the same gesture space: on a resize **handle** it crops (`HandleDrag::Crop`). Move and handle are
different `DragMode`s, so there is no conflict — an Alt-drag of a handle still crops, an Alt-drag of
the body does not snap.

Shift stays rotation/scale related (15° detents, free resize) and does not affect snapping.

## 5. Guides

`SnapResult::guides` holds at most two entries (one per axis). Each has the axis, the canvas-space
value and a kind, plus a human label for tooltips/status. Draw them as 1 px lines:

```rust
if let Some(st) = self.canvas_drag.as_ref() {
    for g in st.guides() {
        let [a, b] = g.screen_line(rect, scale); // rect = the canvas as drawn
        painter.line_segment([a, b], Stroke::new(1.0, theme::accent()));
    }
}
```

Suggested colours when the app lane adds them to `theme`: `Edge` = `theme::accent()`,
`Centre` = accent at reduced alpha, `Item` = a neutral line colour. The painter is
`ui.painter_at(avail)` and already clips to the pane, so lines never bleed outside the canvas.
Guides are cleared by `update` when Alt is held, when nothing is within threshold, and by `cancel`.

## 6. The two canvases

`canvas_pane(ui, avail, vert)` draws both surfaces — `preview()` calls it with `false` (line ~6098)
and the vertical pane calls it with `true` (line ~5818). `program_view` draws the live program
texture without pointer input and needs no snapping.

- **Program** (`CanvasKind::Program`): `commit()` lands the item's final `x`/`y` on whole canvas
  pixels and returns the delta that gets it there — the same rounding today's
  `tf.x = (start.x + nx - bx0).round()` does. This keeps sources on the pixel grid, which matters
  for sharp nearest/point scaling and for OBS-compatible projectors. An item that starts on a half
  pixel lands on a whole one; the delta absorbs the fraction.
- **Vertical** (`CanvasKind::Vertical`): no rounding. The vertical layout is derived by scaling the
  main layout (`Scene::vertical_layout` / `auto_vertical`), so rounding every drag would drift
  against the main composition by half a pixel per gesture.
- Each canvas gets its own `SnapSet` (its own `cw`/`ch` from `canvas_size()` / `vertical_size()`)
  and its own `DragState` kind. Item bounds come from `layout_of(vert, item, size)`, i.e. the
  vertical placement when `vert` is true; `set_layout(vert, ...)` writes it back.
- Both canvases share the 8 screen px feel because `canvas_threshold` uses each pane's own scale.

## 7. Wiring it into `app.rs` (the hook)

Line numbers are from this tree and will drift; the symbol names are the anchors. The code below is
the hook that landed, with the two gesture states folded into one `DragKind`; all of it lives in
`FerrousApp::canvas_pane` except the field.

### 7.1 State

```rust
// FerrousApp, next to the existing `drag: Option<Drag>`:
canvas_drag: Option<crate::canvas_drag::DragState>,
```

Initialise it to `None` in `FerrousApp::starting` next to `drag: None`.

Suggested helper (reads only; rebuilds the set for one canvas):

```rust
/// Snap lines for a drag on one canvas: canvas edges/centre + every other
/// visible item, in that canvas's transform space.
fn snap_set(&self, vert: bool, moving: u64, canvas: egui::Vec2) -> crate::canvas_drag::SnapSet {
    let mut set = crate::canvas_drag::SnapSet::new(canvas, 0.0);
    for it in self.edit_scene().items.iter().filter(|i| i.id != moving) {
        let Some(((w, h), _)) = self.engine.source_info(it.id) else {
            continue;
        };
        let (t, visible) = self.layout_of(vert, it, (w, h));
        if visible {
            let (x0, y0, x1, y1) = t.bounds(w, h);
            set.add_item(
                &it.name,
                egui::Rect::from_min_max(egui::pos2(x0, y0), egui::pos2(x1, y1)),
            );
        }
    }
    set
}
```

(`egui` here is `eframe::egui` — the app crate has no direct `egui` dependency.)

### 7.2 Drag start — `resp.drag_started()`, where the `DragMode::Move` `Drag` is built (~line 6277)

```rust
if !started {
    if let Some(it) = hit(cp) {
        self.selected = Some(it.0);
        if !it.1 {
            self.drag = Some(Drag {
                id: it.0,
                mode: DragMode::Move,
                start_pointer: cp,
                start: it.3,
                src_size: it.2,
                vert,
            });
            self.canvas_drag = Some(crate::canvas_drag::DragState::new(
                cp, // press position, already in canvas units (`to_canvas(p)`)
                it.3,
                it.2,
                if vert {
                    crate::canvas_drag::CanvasKind::Vertical
                } else {
                    crate::canvas_drag::CanvasKind::Program
                },
            ));
        }
    }
}
```

Creating it only on `DragMode::Move` is what keeps handle drags (scale/crop) and rotation on their
existing code path.

### 7.3 Each move — replacing the `DragMode::Move` arm (~line 6355)

Before the existing `self.set_layout(vert, id, src, |tf| ...)` call:

```rust
let moved = match mode {
    DragMode::Move => {
        let set = self.snap_set(vert, id, egui::Vec2::new(cw, ch));
        self.canvas_drag.as_mut().map(|st| {
            st.alt_disables_snap = !snap; // Alt suspends snapping
            st.update(cp, set.targets(), crate::canvas_drag::canvas_threshold(scale));
            st.current_transform()
        })
    }
    _ => None,
};
```

Then replace the **whole** `DragMode::Move` body inside the closure with two lines and leave
`DragMode::Handle` and `DragMode::Rotate` exactly as they are:

```rust
DragMode::Move => {
    if let Some(t) = moved {
        *tf = t; // live, snapped; still no history step (pointer is down)
    }
}
```

`update` never writes the scene; the caller applies `current_transform` live so the engine preview
follows. `history_tick` already treats `pointer.any_down()` as busy, so the whole gesture is one
undo step. (If `canvas_drag` is somehow `None` — a `Move` drag created before this hook existed —
fall back to the old `start` + pointer delta rather than doing nothing.)

### 7.4 Commit once — the `resp.drag_stopped()` block (~line 6411)

```rust
if resp.drag_stopped() && self.drag.as_ref().is_some_and(|d| d.vert == vert) {
    let ended = self.drag.take();
    if let (Some(mut st), Some(d)) = (self.canvas_drag.take(), ended) {
        if let Some(delta) = st.commit() {
            let mut t = st.original();
            delta.apply(&mut t); // quantised final position
            self.set_layout(d.vert, d.id, d.src_size, |tf| *tf = t);
        }
    }
}
```

`commit()` returns `None` — no scene write, no history push — for a cancelled gesture or a move
that rounds to nothing (a sub-pixel twitch on the program canvas). A second call returns `None`,
so a gesture cannot commit twice.

### 7.5 Escape — near the top of `canvas_pane`, after `let resp = ...`

```rust
if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
    if let (Some(mut st), Some(d)) = (self.canvas_drag.take(), self.drag.take()) {
        st.cancel();
        let t = st.original();
        self.set_layout(d.vert, d.id, d.src_size, |tf| *tf = t);
    }
}
```

Only acts while a canvas drag is live, so it cannot eat Escape from a menu or a fullscreen
projector (those run elsewhere).

### 7.6 Guides

Paint after the canvas image, before the selection outline (~line 6415), with the block in §5.
`self.canvas_drag.as_ref()` is `None` outside a gesture, so this costs one branch per frame.

---

## 8. Tests

`cargo test -p ferrous canvas_drag` runs 14 cases: edge snap on each side; the inset moving the
edges; centre snap on both axes; item-to-item edge and centre (six lines per item); threshold
inclusive/outside; the screen-to-canvas threshold conversion; Alt; tie-break determinism (two runs
identical, canvas centre beats an item line at the same value); the no-side-change guard; one
commit per gesture plus the sub-pixel no-commit; whole pixels on the program canvas versus
fractions on the vertical; Escape restoring the press-time transform; and guide screen geometry.
