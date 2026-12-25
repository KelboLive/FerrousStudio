# Reorder by keyboard — Scenes and Sources docks

**Status:** review diff only (`reorder.diff`). Not compiled, not run: this lane may not invoke
cmake, cargo, `ferrous_qt.exe` or git. `qmllint` 6.8.3 parses all four files; the only warnings are
the module-resolution noise you get when a `ui-qt/` file is linted from outside the module
(`DockRail`/`FerrousButton`/`Theme` "not found", `unqualified` access) and the pre-existing
`Quick.layout-positioning` warnings (`SceneRow.qml:121-122`, `SourceRow.qml:307`), which are in the
shipped files too. No new imports, no new files, no `CMakeLists.txt` change.

Closes rows 1 and 2 of `docs/archive/A11Y-GAPS.md` §2 (the top two items of its Top 10):

| file:line (before) | gap | now |
|---|---|---|
| `ScenesPanel.qml:269` | reorder only via drag (`SceneRow.qml:92`); `handleListKey` (`:46-69`) and the menu had no move | Ctrl+Up/Down (Ctrl+Home/End to the ends), menu items, keys in the row description |
| `SourcesPanel.qml:300` | same (`SourceRow.qml:226`); key map (`:132-165`) had none | same, sibling-scoped (see *The group decision*) |

Four files change: `ui-qt/ScenesPanel.qml`, `ui-qt/SceneRow.qml`, `ui-qt/SourcesPanel.qml`,
`ui-qt/SourceRow.qml`. `+208 / -15`.

---

## Key map

| key | command | where |
|---|---|---|
| **Ctrl+Up** | move the current row one position earlier | focused Scenes or Sources list |
| **Ctrl+Down** | move the current row one position later | focused Scenes or Sources list |
| **Ctrl+Home** | move the current row to the first position | focused Scenes or Sources list |
| **Ctrl+End** | move the current row to the last position | focused Scenes or Sources list |
| Up / Down / Home / End (unmodified) | navigation, **unchanged** | both lists |
| F2 / Return / Delete / Space / Left / Right / Ctrl+G | unchanged | both lists |

### Why these keys

- **Ctrl+Up/Down** is what `A11Y-GAPS.md` §2 asks for. It is free in `ui-qt/`: the only modifier
  chords on these lists are `Ctrl+G`/`Ctrl+Shift+G` (`SourcesPanel.qml:149`); nothing anywhere in
  `ui-qt/` binds Ctrl+Up or Ctrl+Down (checked every `ControlModifier` use: `Main.qml:4029,4041,4049,4058`,
  `SourceRow.qml:350`, `SoundboardPanel.qml:361`, `SourcesPanel.qml:149`). Alt+Up/Down was rejected
  because Alt is the Windows menu-bar modifier and the app already uses it for mnemonics.
- **Ctrl+Home / Ctrl+End** are the move-to-ends form because plain **Home/End are already
  navigation** in both lists (`ScenesPanel.qml:53-60`, `SourcesPanel.qml:139-146`). That is the
  "if the tree already uses those keys for something else" case in the task; the unmodified keys
  keep their meaning, and no other Ctrl+Home/End chord exists in the shell.
- The list keeps focus for the whole gesture: the keys are handled in `handleListKey`, which is
  wired to `Keys.onPressed` on the `ListView` (`ScenesPanel.qml:241`, `SourcesPanel.qml:487`).
- Context-menu labels carry the chord in the app's existing style —
  `qsTr("Close focused dock (Ctrl+W)")` (`Toolbar.qml:399`) — so the menu text is also the
  accessible name a screen reader reads for that item.

---

## Bridge calls: none added, the drag commit is reused

### Scenes

| step | file:line |
|---|---|
| drag grip emits `dragCommitted(from, to)` | `ui-qt/SceneRow.qml:92-113` |
| panel used to inline the commit | `ui-qt/ScenesPanel.qml:269-273` |
| that body is now `commitSceneMove(from, to)` | `ui-qt/ScenesPanel.qml` (added), called from the drag delegate and from the keys/menu |
| `EngineBridge.moveScene(int from, int to)` | `ui-qt/enginebridge.h:213`, `ui-qt/enginebridge.cpp:4033` |
| FFI `ferrous_scene_move` | `crates/ferrous-ffi/src/scenes.rs:494` — remove then insert at `to`; the active scene follows its scene (`:485-489` doc, `:519-530` code) |

`commitSceneMove` is the drag body verbatim: `engineBridge.moveScene(from, to)`, then
`selectedIndex = engineBridge.activeScene`, `selectedScene = engineBridge.activeSceneName`. The only
addition is a bounds/`from === to` guard, which the drag handler already enforced by never emitting
`to === from` (`SceneRow.qml:109-111`).

### Sources

| step | file:line |
|---|---|
| drag grip emits `dragCommitted(from, to)` | `ui-qt/SourceRow.qml:226-255` |
| panel calls `commitDrop(from, to)` | `ui-qt/SourcesPanel.qml:539-543` |
| `commitDrop` = `setSourceParent` + `moveSource` | `ui-qt/SourcesPanel.qml:285-307` (`:294`, `:300`) |
| `EngineBridge.moveSource(qulonglong id, int index)` | `ui-qt/enginebridge.h:228`, `ui-qt/enginebridge.cpp:4101` |
| FFI `ferrous_source_move` | `crates/ferrous-ffi/src/scenes.rs:885` — removes, then inserts at the index in the **post-removal** list (`:933-946`), which is why "insert at the target's old index" lands after it when moving down |

The keyboard path calls the *same* `commitDrop`, with one new optional argument:

```qml
function commitDrop(from, to, intoGroups)      // was commitDrop(from, to)
    if (target.isGroup === true && intoGroups !== false) { ...setSourceParent... }
    else { ...setSourceParent if the parent differs, then moveSource... }
```

Drag and the `--verify` group cases call it with two arguments and keep the old behaviour
(`Main.qml:7308, 7318, 7327, 7334`). The keyboard passes `false`, so a move can never re-parent by
accident. For a same-parent move the `setSourceParent` guard (`SourcesPanel.qml:297`) is false and
the engine sees exactly one `ferrous_source_move` — the same request a drop on that row makes.

---

## The Scenes case

1. `selectedIndex` is the live scene, and `ScenesPanel` keeps it equal to the keyboard current row.
2. **Ctrl+Down** on the live scene 1 of 3 → `moveSceneBy(1)` → `commitSceneMove(1, 2)` →
   `ferrous_scene_move(1, 2)`. The engine rewrites the collection order and moves `current` with the
   scene; the panel then reads `engineBridge.activeScene` (2), so the selection ring, the accent bar
   and the LIVE pill all stay on the scene that moved. `collectionChanged` restores
   `ListView.currentIndex`, exactly as after a drop.
3. **Ctrl+Up** on row 0, **Ctrl+Down** on the last row: the target is out of range, so
   `commitSceneMove` returns before touching the bridge — no engine call, no rebuild.
4. **Ctrl+Home / Ctrl+End**: `commitSceneMove(from, 0)` / `commitSceneMove(from, count-1)`; the FFI
   is a real remove+insert, so any distance works. `positionViewAtIndex(…, ListView.Contain)` keeps
   the moved row on screen.
5. **Context menu**: `Move up (Ctrl+Up)` / `Move down (Ctrl+Down)` act on `contextIndex` — the row
   the menu opened on — and do **not** select it first. Selecting a scene calls
   `ferrous_scene_set_current` (`ScenesPanel.qml:140`), i.e. it would cut the program over; a
   reorder must not. The selection therefore follows the live scene, which is what the drag path
   does too (`commitSceneMove`).

## The Sources case

The model (`engineBridge.sourceRows`) is the engine's flat item list re-grouped into a tree: a
group, then its members, minus the members of a collapsed group (`enginebridge.cpp:3824-3909`).
Each row keeps its `parent` id, and the engine's list positions stay the authority for
`moveSource`.

- **Siblings only.** `siblingIndex(direction)` walks the visible rows from the current one until it
  finds a row with the same `parent`; `siblingEdge(last)` does the same from either end. Then
  `moveSelectedTo(target)` checks the parent again and calls `commitDrop(current, target, false)`.
- **A group in between.** Moving a top-level row past a group (or a group past a top-level row)
  moves it past the group's whole block. The tree cannot place a top-level row between a group and
  its members, and this is the same item order a drop on the row after the group produces today.
- **Inside a group**, children swap with their siblings and never leave the group; at the first or
  last child the move is a no-op. To leave a group the user still drags onto a top-level row (drop
  semantics unchanged) — no keyboard re-parent was invented.
- **Locked rows do not move**, matching the disabled grip (`SourceRow.qml:230`) and the engine's
  lock rule; the row stays selectable so it can be unlocked. `Ctrl+Home/End` are refused the same
  way.
- **Multi-selection** (Ctrl+click, `multiIds`) is unaffected: Ctrl+Up/Down moves the current row
  only, which is what a drag does (it moves one row). `commitDrop` already leaves `multiIds` alone,
  so the other highlighted rows keep their highlight and their ids.
- **Refusal**: `commitDrop` → `showRefusal()` puts the engine text into `actionError`, drawn by the
  `Accessible.AlertMessage` line (`SourcesPanel.qml:625-626`). A refused keyboard move is announced
  by that line; a locked-row attempt never reaches the engine and says nothing (the row's
  description already says it is locked).

## The group decision (edge case)

**A keyboard move is scoped to the current row's siblings and never re-parents.** Ctrl+Down on the
last child of a group, or Ctrl+Up on the first child, does nothing; Ctrl+Down on a top-level row
placed above a group lands after the group's block. The alternative — reuse drag "drop onto a group
row" and nest — was rejected because a key press has no visible drop target: "down one" would
silently change the parent (and with `keepVisual` rewrite the source's placement) for a user who
cannot see where it went. First/last rows are no-ops (no engine call), and a multi-selection moves
only the current row, matching drag.

---

## Model check of the sibling arithmetic (not a run of the app)

`docs/wip/reorder/.work/check_siblings.py` re-implements `buildSourceTree()` (the tree order),
`siblingIndex`/`siblingEdge` (the target) and the one `ferrous_source_move` that `commitDrop` issues
(remove, then insert at the target's pre-removal index). It runs 19 cases — plain siblings at both
ends, a row past an expanded and a collapsed group, a group whose block moves, a child that cannot
leave its group, Ctrl+Home/End inside and outside a group, and a nested group where a child's own
subtree must travel with it. **19/19 pass.** It is evidence for the index maths only; the QML itself
was not executed here.

`docs/wip/reorder/.work/check_diff.py` applies `reorder.diff` to the four `ui-qt/` originals without
git and compares the result with the edited copies: **all four files apply cleanly and match**
(5 + 2 + 6 + 2 hunks).

---

## What a screen reader announces after a move

Honest answer: **the move itself is not announced.** Qt 6.8's QML accessibility has no live-region
or announcement API (no `Accessible.announce`, no aria-live equivalent), and this change does not
fake one. What the change does guarantee:

1. **Selection stays on the moved item.** `commitSceneMove` follows `engineBridge.activeScene`
   (the engine keeps the moved scene current); `commitDrop` re-selects by id. So the next focus /
   current-item query reads the row that moved, not its neighbour.
2. **The row says what it can do.** `SceneRow.qml:31-37` and `SourceRow.qml:61-77` now include the
   keys in `Accessible.description`, e.g.

   > "Hero Display, Display Capture, visible. Ctrl+Up and Ctrl+Down move this source one position;
   > Ctrl+Home and Ctrl+End move it to the first or last position."

   and for a scene: "Intro, LIVE, Ctrl+Up and Ctrl+Down move this scene; Ctrl+Home and Ctrl+End
   move it to the top or bottom." A locked source says "Ctrl+Up and Ctrl+Down cannot move a locked
   source." instead.
3. **Position metadata is correct after the move.** `ListView.count` is unchanged and
   `currentIndex` is the moved row's new index, so "item N of M" is the new position.
4. **A refused source move is spoken** — the `AlertMessage` text from the engine.

In practice on Windows, NVDA/JAWS say nothing at the moment Ctrl+Up/Down is pressed; the row is
re-read the next time it is queried (arrowing away and back, or the reader's read-current-line
command). A spoken confirmation ("Moved up, item 2 of 7") would need a live-region mechanism in
`Main.qml`, which is outside this lane; if the owner wants it, it is a separate change with its own
polish/verbosity decisions.

---

## Untouched, and why it is safe

- **Drag/drop**: the grip handlers (`SceneRow.qml:92-113`, `SourceRow.qml:226-255`) are not edited.
  Their commit bodies moved into shared functions with identical code; the only guarded-out input is
  `from === to`, which the handlers never emit. Source drops onto a group still re-parent (`intoGroups`
  defaults to `true`; every existing caller, including the `--verify` group cases, passes two
  arguments).
- **Arrow navigation**: the new branches test `event.modifiers & Qt.ControlModifier` first and accept
  the event, so the plain-arrow/Home/End branches below them run exactly as before. Ctrl+Up never
  reaches the selection step.
- **Multi-select**: `toggleMulti`/`groupTargets`/`multiIds` are not touched; `selectIndex` still
  clears the set on a plain selection, and a move does not.
- **No new imports**: `ListView.Contain`, `Menu`, `MenuItem`, `MenuSeparator`, `FerrousButton` and
  `Qt.ControlModifier` all come from the two existing imports.
- The context menu is taller (two extra scene items, two extra source buttons). No `--verify` case
  enumerates or screenshots that popup today (the group captures are `groups-01/02/03`, panel and
  refusal only).

## Applying

1. Apply `reorder.diff` at the repo root (`git apply docs/wip/reorder/reorder.diff`, or copy the four
   files in `docs/wip/reorder/.work/` over `ui-qt/`). The patch is CRLF, like the QML working tree
   and the other patches under `docs/wip`.
2. Rebuild the Qt shell and run the smoke gate, then the full suite at merge:
   - manual: scenes — Ctrl+Down on the live scene, arrows away and back (selection and LIVE follow
     the scene); first/last row no-op; Ctrl+End from the top scrolls the row into view; right-click a
     non-live scene → Move up does **not** switch the program.
   - manual: sources — a flat list, then a group with two members (child moves inside the group; the
     top-level row moves past the whole group), a locked row (no move), Ctrl+click two rows then
     Ctrl+Down (only the current row moves, both stay highlighted).
   - existing coverage that must stay green: `Main.qml:1951-1973` (case 42, reorder round trip),
     `:4931-4960` (229, list keyboard surface), `:6208-6256` (331/332, focus chain and unnamed
     stops), `:7300-7342` (405-407, `commitDrop` group semantics/refusal), `:7408-7491`
     (411-414, collapse/ungroup).
3. If a reviewer wants the move confirmed in the `--verify` run, the natural addition is a case that
   calls `sourcesPanel.moveSelected(1)` / `scenesPanel.moveSceneBy(1)` and asserts the row id order;
   `Main.qml` is outside this lane, so none was added.

## Review notes / open choices

- **Ctrl+Home/End**: kept because the task asked for the modified Home/End and the plain keys are
  already navigation. If the owner prefers only the two arrow chords, delete `moveSceneToEdge` /
  `siblingEdge` / `moveSelectedToEdge` and their two branches in each `handleListKey`; nothing else
  depends on them.
- **Row description length**: the key sentence is long and is read on request, not automatically.
  It is the only in-product place the chords are documented besides the menus, so it was preferred
  over a silent row.
- **Ctrl+Shift+Up/Down** also moves (the test is `& Qt.ControlModifier`, like the panel's existing
  Ctrl+G branch). No shift-extend-selection exists in these lists, so nothing is shadowed.
