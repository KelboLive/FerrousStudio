# w3b — Scenes dock: tiles + transition card

**Status:** replacement files for `ui-qt/ScenesPanel.qml` and `ui-qt/SceneRow.qml`. Not compiled, not run (no cmake,
cargo, `ferrous_qt.exe` or git in this lane). `qmllint` 6.8.3 parses both files; the only findings are the
`Theme`-singleton import warning you get when the file is linted outside the module, and the pre-existing
`Quick.layout-positioning` warning for the 6 px status dot inside the row's `RowLayout` (it is in the shipped file
too). Both files are already listed in `ui-qt/CMakeLists.txt` (lines 134-135) — no new files, no new imports
(QtQuick, QtQuick.Controls, QtQuick.Layouts, as before).

Sources: `docs/mockups/ui-studio-v4.html` (`.tiles`, `.tile`, `.tile.on`, `.tile .dot`, `.tile.add`, `.trans`),
`docs/mockups/ui-vertical-studio.html` (`.tile .nm` + `.vtag`), `docs/mockups/ui-kit.html`,
`docs/mockups/README.md` (palette, 9 px floor, radius scale, state, motion), `ui-qt/Theme.qml`.

---

## Public surface — `ScenesPanel.qml`

Everything `Main.qml` reaches is unchanged. Verified by grepping every reference first: `Main.qml:899, 1363-1370,
1903-1904, 4943-4975, 5031-5049, 5442, 5517-5586, 5725, 6206-6207, 6246-6310, 7137, 7844`.

| Member | Was | Now |
|---|---|---|
| `int selectedIndex` | index in the engine list | same |
| `string selectedScene` | live scene name | same |
| `int contextIndex` | tile that opened the menu | same |
| `bool dockActive` + `signal dockCommand(string)` | KDDW tab marker / float-close | same |
| `alias listView` | the `ListView` | the **`GridView`** (`count`, `currentIndex`, `activeFocus`, `positionViewAtIndex` all present) |
| `alias renameDialogRef` | rename dialog | same |
| `signal sceneActivated(string)` | forwarded to `Main.qml` | same |
| `moveSelection(delta)`, `handleListKey(event)`, `stepSelection(delta)`, `focusList(reason)` | keyboard surface | same signatures; keys below |
| `selectScene(i)`, `addSceneNow()`, `removeSelected()`, `beginRenameSelected()`, `beginRenameAt(i)`, `applyRename(name)` | CRUD + rename | same (see *Behaviour notes*) |
| `collectionDocument()`, `collectionTransitionValue()`, `sceneTransitionAt(i)` | collection JSON readers | same |
| `openSceneTransition(i)`, `closeSceneTransition()`, `openSceneTransitionForVerify(i,v)`, `applySceneTransitionForVerify(i,d,v)`, `closeRename()`, `transitionDialogOpen` | transition + verify helpers | same |
| `sceneMenu`, `SceneTransitionDialog`, `RenameDialog` | context menu, dialogs | same items (Rename / Scene transition… / Remove) |

Added (nothing removed): `gridColumns`, `tileGutter`, `tileThumbHeight`, `tileNameHeight`, `tileCellHeight`,
`dragFrom`, `dropIndex`, `sceneFacts`, `collectionTransition`, `transitionKinds`, `transitionKindLabel()`,
`transitionSummary()`, `refreshSceneFacts()`, `sceneFactsAt()`, `selectedFacts`, `transitionText`,
`transitionTooltip`, `canvasTagFor()`, `dropEdgeFor()`.

## Public surface — `SceneRow.qml`

| Member | Was | Now |
|---|---|---|
| `string label`, `string meta`, `bool selected`, `bool keyboardCurrent`, `bool live`, `int rowIndex`, `int rowCount`, `real dragOffset`, `int rowHeight` | row contract | unchanged, same defaults |
| `signal clicked()`, `doubleClicked()`, `contextRequested(real x, real y)`, `dragCommitted(int from, int to)` | interaction | unchanged, same argument conventions |
| row visual | fill + 2 px leading accent bar + LIVE pill / count + grip | byte-for-byte the same, wrapped in `rowContent` |

Added: `bool tile` (default `false` — the row shape is the default, so any existing use keeps working), `canvasTag`,
`sourceCount`, `gutter`, `thumbHeight`, `nameHeight`, `cellWidth`, `cellHeight`, `columnCount`, `dropEdge`,
`dragOffsetX`, `dragTarget`, `signal dragMoved(int from, int to)`, `targetIndexFor(dx, dy)`.
Accessible role/name/selected/description are unchanged in both shapes.

**Why one file, two shapes:** the click / double-click / context contract, the grip and its drag maths, and the
accessible name are the same in a list and in a grid; two files would have meant two reorder implementations to keep
in sync. The row shape stays the default, so the list path keeps working unchanged.

---

## What changed

**Tiles (the point of the wave).** `GridView`, 2 columns, `cellHeight` = 40 thumb + 1 rule + 22 name + 8 gutter = 71.
The gutter lives *inside* the cell (`cellWidth = floor(width / 2)`, delegate inset by the gutter on its trailing
edges), because `GridView` has **no `spacing` property** — qmllint rejects it, and the cell size is the spacing. An
odd panel width therefore loses 1 px on the right instead of pushing the second column off-screen.

- 40 px thumb area = `Theme.panelFill` inset screen with the scene glyph and `N src`; on the active tile a 12 %
  accent wash. The mockup's painted gradient is not reproduced (README: one palette, no hard gradients) and there is
  **no per-scene image in the ABI** — see *Omissions*.
- Name 11 px, `Text.ElideRight`, `maximumLineCount: 1`, 4 px side padding; DemiBold + `Theme.text` when active.
- Active tile: 1 px `Theme.accent` border plus a 2 px painted halo at 12 % (`Theme.space1` outside the tile), and the
  live dot (6 px `Theme.live` + 10 px 28 % halo, top-right, 4 px inset). No shader, no `MultiEffect`, no shadow.
- Canvas tag: `V` (9 px mono, `Theme.accent`) when the scene's collection entry has a non-empty `vertical` plan.
- Drop indicator: while a grip drag runs the target tile draws a 2 px `Theme.accent` bar on the edge the scene would
  land on (`dropEdge` = -1 before / 1 after; the panel derives it from `dragFrom`/`dropIndex`).
- `+` add tile = the grid footer, one cell wide with the same gutter, `Theme.lineSoft` hairline, `+` glyph, hover
  fill, `Accessible.name: "Add scene"`.

**Transition card.** Under the grid, in the same 8 px inset (`ui-studio-v4.html` `.trans`), `Theme.surface` +
`radiusSm` + `lineSoft` hairline: kicker `TRANSITION` (9 px mono, 1 px tracking), the effective value (`Fade · 300 ms`,
`· scene` when the scene overrides the collection default, tooltip spells out both) and one compact full-width
`Configure transition…` button bound to `openSceneTransition(selectedIndex)` — the same call the context menu makes.
The value comes from the collection document, parsed once per collection change (`refreshSceneFacts`), not per
binding.

**Dock rail** unchanged (label `N scenes`, add/remove/rename, `⋯` float/close). **Empty state** unchanged.

**Behaviour notes**

- `selectScene()` now calls `positionViewAtIndex(index, GridView.Contain)` so an added scene is scrolled into view;
  it does not re-select, so the existing no-feedback-loop guard is untouched.
- Arrows: Up/Down step a whole row (2), Left/Right step one tile; Home/End/F2/Return/Delete as before. `stepSelection(1)`
  keeps its meaning and the `--verify` case that calls it still logs `selectedIndex`/`activeScene` unchanged.
- Drag reorder commits through the same `engineBridge.moveScene(from, to)` + `activeScene` resync as before. The
  arithmetic is cell-based (`round(dx / cellWidth)`, `round(dy / cellHeight)`, × column count), not pixel rows.
- The tile's reorder grip is the leading 12 px column (`Theme.iconSm`); that column is excluded from the tile's click
  target exactly as the row excludes its 20 px grip column, so a press there drags and never selects.

**Nothing else in the panel was touched:** add/remove/rename/apply, the transition dialog entry points, the verify
helpers, the context menu, the `Connections` resync and the `Component.onCompleted` seeding all keep their old bodies.

---

## Token mapping (be honest in review)

| Mockup | Used here | Why |
|---|---|---|
| name `font-size: 10.5px` | `Theme.fontTable` (11) | Qt 6.8.3 silently drops a fractional `font.pixelSize`; the build lints it. 10.5 rounds up |
| `.nm{padding:5px 6px}` | `Theme.space2` (4) side padding, height 22 | 5/6 are not tokens; 4 keeps ~64 px for the name at a 176 px dock |
| `.tiles{gap:7px}`, `.trans{margin:0 8px 8px}` | `Theme.space3` (8) gutter, 8 px content margins | 7 is not on the 4·8·12·16 scale |
| `.tile .thumb` radial + linear gradient | `Theme.panelFill` + 12 % accent on the active tile | one palette, no hard gradients; also avoids a per-tile shader |
| `.tile{border-radius:8px}` | `Theme.radiusSm` (8 / 10 / 4 per shell) | the shell's control radius token |
| `.tile{border:1px var(--line)}` | `Theme.lineSoft` at rest, `Theme.hoverBorder` on hover, `Theme.accent` when active | existing hairline tokens |
| `box-shadow: 0 0 0 1px accent, 0 10px 22px -16px` | 1 px accent border + 2 px 12 % halo | elevation level 0 never gets a shadow (`UI-REFRESH §3.5`) |
| `.dot` 5 px + `0 0 7px` glow | 6 px dot + 10 px 28 % halo | integer dot radius (3); the halo is a painted rect, not a blur |
| `.tile.add` 14 px `+` | `Theme.iconMd` (16) MDL2 add glyph | the app's icon set, same glyph as the rail's add |
| 22 px card buttons | `FerrousButton { compact: true }` (24) | `controlSm`; the primary style is not used (see below) |
| focus = 2 px accent ring, 2 px offset | 2 px `Theme.text` ring | the repo's convention (`FerrousButton`, the shipped `SceneRow`); cases 230-232 photograph this ring in all three shells |

Only computed colours are the three washes (`Qt.rgba(Theme.accent…, 0.12)`, `Theme.live… 0.18/0.28`), which are the
mockup's own alphas; every structural colour is a `Theme` token.

---

## Omissions — what the mockup (or the panel) cannot express

1. **Per-scene thumbnails.** `ferrous_engine_collection_json()` carries scene name/items/transition/vertical, not a
   frame, and there is no scene-preview texture export. The thumb area is an honest placeholder (inset + glyph +
   `N src`), not a fake picture. A real thumbnail needs an engine/ABI export (a per-scene read-back) and a GPU-budget
   decision before it can be drawn.
2. **The card's primary `Transition` button.** There is no `set_program`-with-transition in the ABI; a scene change
   makes the engine play the stored transition. Drawing that button would be a dead action (README: *a dead action is
   worse than none*), so the card has one live action only.
3. **`BOTH` tag.** Only `V` is derivable (the scene has a `vertical` plan). Nothing in the collection records
   scene-level canvas membership, so `BOTH` would be invented. `V` appears only after the scene has been planned in
   the Vertical dock.
4. **Scenes × search (`⌕` in the mockup header).** The dock header is KDDW's title bar plus the 28 px `DockRail`;
   there is no scene filter API and adding a text field here would be a new stock control (the migration audit counts
   those) for a feature nobody has specced. Not drawn.
5. **Scene groups.** The panel has no group affordance today and scene groups do not exist in the engine — grouping is
   an item feature (`groupSources`/`ungroupSource`, `SourcesPanel`). Nothing was added or removed.
6. **Add-tile placement.** The `+` tile is a `GridView` footer, sized from `cellWidth`/`cellHeight` (not from the
   footer's own width, which a vertical view may stretch). Whether a footer flows into the free cell after an odd
   count or starts a new row is view behaviour this lane could not run; either way it is one cell wide and the mockup
   reads the same at an even count. Making it always fill the free cell would need a synthetic model row, which would
   break `listView.count === scenes.length` and the arrow-key bounds.
7. **Row view switch.** The mockup only shows tiles, so the panel does not expose a tiles/rows toggle: `SceneRow`'s
   row shape (default, `tile: false`) is the list path, still correct for a `ListView`, but nothing switches to it at
   runtime. That decision (`UI-REDESIGN-COVERAGE.md`: "Row view still exists for long lists? decide") stays open.
8. **No scrollbar.** As before, the dock scrolls by wheel and by keyboard; the mockup's scrollbar nook is the kit
   scrollbar, which has no Ferrous component yet.
9. **Two add affordances.** The rail's `+` and the mockup's `+` tile now both exist. `UI-REFRESH §2.4` flagged the
   *old* pair (header `+` and footer `+ Add Scene`, 34 px apart); the tile is the grid's own affordance and the mockup
   asks for it, but a reviewer can delete the footer if the duplication is not wanted.

## Applying this

1. Copy both files over `ui-qt/ScenesPanel.qml` and `ui-qt/SceneRow.qml`; nothing else changes (no `CMakeLists`, no
   `Main.qml`, no bridge).
2. The a11y cases that read `scenesPanel.listView` keep working: a `GridView` has `count`, `currentIndex`,
   `activeFocus`, `forceActiveFocus()`, `positionViewAtIndex()`. The four `--verify` captures named
   `107/108/109-a11y-scene-row-*.png` and `340/341/342-a11y-focus-ring-*.png` will now show tiles with a 2 px focus
   ring — that is the intended new evidence, not a failure.
3. Worth a human pass in the shell: drag a scene from tile 2 to tile 1 and back (the engine reorder is already
   covered by `Main.qml:1951-1956`, but only the *UI* drag is new), and check the add tile with an odd and an even
   scene count.
