# Wave 3a — the Sources dock and its rows, on the v4 column grid

**Status: authored, not applied, not built.** These are complete replacements for
`ui-qt/SourcesPanel.qml` and `ui-qt/SourceRow.qml`. Nothing in the tree was modified to produce
them, and no cmake / cargo / `ferrous_qt.exe` / git command was run (per the lane instructions).
The only tools run were two static ones from the Qt install, on copies in a temp directory:
`qmlformat` (parses) and `qmllint` (checked against a copy of the whole `ui-qt` module). Results
are at the end. A reviewer copies the two files over and runs the verification listed there.

**Scope.** The Sources dock body and the row. Outside the two files: the `DockRail` header, the
`AddSourceMenu`, the `RenameDialog`, the row context menu's controls and the `FerrousEmptyState`
are untouched (same instances, same bindings). The row's public surface and every `engineBridge`
call are unchanged by construction; what moved is drawing, layout and where the drag handle is.

**Evidence used.** `docs/mockups/ui-studio-v4.html` (the row: 30 px, indent, 12 px glyph,
1fr name, `46px` right-aligned tabular meta, 12 px lock slot, eye; `.row.dim > *` at 45 %;
`.rows{padding:4px}`) and `ui-vertical-studio.html` (the same row written out with the 12 px
spacer, `.row .meta{width:46px;text-align:right;font-variant-numeric:tabular-nums}` and
`.row .lockslot{width:12px}`); `docs/mockups/ui-kit.html` (the state table, the drag ghost /
insertion / into / refused nooks); `docs/mockups/ui-chrome.html` §05 (the icon sheet: 24 viewBox,
1.7 stroke, round cap and join, fill none — "the shell currently draws these from Segoe MDL2
glyphs; this sheet is the replacement", and "icons never carry a colour of their own"); `docs/
mockups/README.md` (palette, 9 px floor, radius scale, motion); `ui-qt/Theme.qml`;
`docs/archive/UI-REFRESH.md` §3.9 and C05 (the eye is `muted`/`faint`, never the accent; rows are 30 px
with a 12 px leading inset and 8 px trailing gap); `ui-qt/enginebridge.h` and
`enginebridge.cpp:3822` (`buildSourceTree`, the row fields).

---

## The grid, as implemented

```
 12 | glyph 12 | 8 | name (fill, elide) | 8 | meta 46 | 8 | lock 12 | 8 | eye 12 | 8
 ^ leading inset + 12 per group level
```

| Column | Width | Source |
|---|---|---|
| leading inset | `Theme.space4` (12) + `Theme.space4` per `depth` | mockup `.row.child` = one extra step |
| glyph / chevron slot | `Theme.iconSm` (12) | mockup `.ic` 12 × 12 |
| gap | `Theme.space3` (8) | mockup `gap:7px`, snapped to the 4/8/12 scale |
| name | fills, `Text.ElideRight`, `fontBody` 12, DemiBold when selected | mockup `flex:1; text-overflow:ellipsis` |
| meta | **46** fixed, right-aligned, `monoFont` 10 | mockup `width:46px;text-align:right;font-variant-numeric:tabular-nums` |
| lock slot | `Theme.iconSm` (12) | mockup `.lockslot{width:12px}` |
| eye | `Theme.iconSm` (12) | mockup 12 px eye |
| trailing | `Theme.space3` (8) | C05 |

Row height is `Theme.rowDock` (30) and the `ListView` now has `spacing: 0`, so a row is exactly
one `rowHeight` and the drag's `Math.round(offset / rowHeight)` counts real rows (the old 2 px
`space1` gap was never in that arithmetic). At the mockup's 226 px dock the name column is
**100 px** (226 − 126 of fixed columns and gaps), 88 px at depth 1.

The fixed columns mean a dock narrower than ~150 px starves the name; that is the mockup's trade
too (its `1fr` shrinks the same way). The three icon slots carry
`Layout.minimumWidth = maximumWidth = Theme.iconSm`, so a narrow dock ellipsises the name instead
of shrinking a glyph column below 12 px. The dock's minimum width should stay ≥ 160.

---

## `ui-qt/SourceRow.qml`

### Public surface — preserved exactly

| Kind | Names |
|---|---|
| properties (24) | `sourceId`, `label`, `kindLabel`, `sourceVisible`, `locked`, `selected`, `keyboardCurrent`, `rowIndex`, `rowCount`, `dragOffset`, `rowHeight`, `stateText`, `stateTone`, `stateDetail`, `depth`, `isGroup`, `childCount`, `collapsed`, `effectiveVisible`, `dropHint`, `multiSelected`, `indent` (readonly), `leadWidth` (readonly), `dimmed` (readonly) |
| signals (9) | `clicked()`, `doubleClicked()`, `visibilityToggled()`, `lockToggled()`, `dragCommitted(int,int)`, `dragPreview(int,int)`, `collapseToggled()`, `contextRequested(real,real)`, `toggleSelected()` |
| functions | none existed; `kindGlyphFor(kind)` is added |
| `Accessible.*` | `role`, `name`, `description`, `selected` byte-identical |

`rowHeight`'s default is now `Theme.rowDock` instead of the literal `30` — same value, token
first. `indent` is still `depth × one spacing step`; the step is `space4` (12) instead of
`space5` (16) because the mockup indents children once by 12. `leadWidth` keeps its meaning
("everything left of the name") and is now `space4 + indent + iconSm + space3`.

### Added (read-only, no call site needs them)

| Added | Why |
|---|---|
| `tailWidth` | lock + eye + their gaps (40); the click target's right margin |
| `bodyInset` | where the click target starts: after the chevron on a group, at the glyph on a member |
| `metaWidth` | the 46 px column, named once |
| `faded` | "fade the row" (`!sourceVisible || dimmed`) for the single content opacity |
| `kindGlyph` / `kindGlyphFor()` | kind mark for the leading slot |
| `kindShort` | the kind's first word for the 46 px column |
| `metaText`, `metaColor` | the meta column's text and tone |

### ids

| Old id | New | Note |
|---|---|---|
| `row` | `row` | root `Item`, unchanged |
| `hover` | `hover` | the root `HoverHandler`, unchanged |
| `lockKey` | `lockKey` | still the whole lock slot `Item` (the key inside is a `Shape`) |
| `drag` | `drag` | the same `DragHandler`, same two handlers, same guard |
| `stateLabel` | `stateLabel` | now the 46 px meta `Text` (it is the element that prints `stateText`) |
| `stateHover` | `stateHover` | the `HoverHandler` that shows `stateDetail` as a tooltip |
| `grip` | — | removed: the mockup has no grip column, and the row body is the handle (see Drag) |
| `kindText` | — | removed with the kind badge; the kind is the leading glyph + the first word in the meta column, and the full label stays in `Accessible.name` |
| — | `content`, `glyphSlot`, `nameLabel`, `eyeSlot`, `lockHover`, `body`, `dragAnchor` | new, file-local |

No `property alias` ever exposed any of these ids, so nothing outside the file read them; the
table is for the diff.

### engineBridge

The row never touched the bridge before and does not now: it only emits
`visibilityToggled` / `lockToggled` / `collapseToggled` / `dragCommitted` / `dragPreview` /
`contextRequested` and the panel maps them to `setSourceVisible` / `setSourceLocked` /
`setSourceCollapsed` / `commitDrop` / the row menu. Zero `engineBridge.` references in both files
before and after.

### What changed and why

**The grip is gone; the body is the handle.** The `DragHandler` is kept, with its
`enabled: !row.locked` guard and its two handlers verbatim, but it is now declared on the row
root with `target: dragAnchor` (a 0×0 invisible anchor). Without an explicit target a
`DragHandler` moves its parent item — the list owns the delegate's x/y, so the row must move by
`dragOffset` alone, which is what the handlers already do.

The handler is on the row root; the click `MouseArea` is a child of that root. The press is
delivered to the `MouseArea` first and it takes the exclusive grab, but the agent still visits
the root's handlers for the same point — `QQuickDeliveryAgentPrivate::pointerTargets` adds an
item that *contains* the point even when a child is the press target — and
`QQuickPointerHandler`'s default `grabPermissions` is
`CanTakeOverFromItems | CanTakeOverFromHandlersOfDifferentType | ApprovesTakeOverByAnything`
(Qt 6.8 `qquickpointerhandler.cpp`). On the first move past the system drag threshold the handler
therefore takes the exclusive grab and the `MouseArea` is cancelled rather than clicked. Click,
double-click, Ctrl+click and right-click behave exactly as before; a locked row still cannot
reorder.

If a real run ever shows the row not dragging, the fallback is a 12 px grip column in front of
the glyph — one `Item` plus this same `DragHandler`, i.e. the 1.1.x shape.

**The kind badge folded into the row.** It used to be a bordered pill that appeared only when
`kindLabel !== label`, and it could not share a row with a fixed 46 px meta column. The kind is
now the 12 px glyph in the leading slot, and its first word (`Display`, `Video`, `Media`, …) is
the meta column's last-resort fact. `Accessible.name` still says `label, kindLabel`, so nothing
was lost to a screen reader. The glyph map is 5 MDL2 codepoints plus the generic source glyph the
panel's empty state already uses: camera (`E722`) for video/camera kinds, microphone (`E720`) for
audio, globe (`E774`) for browser, link (`E71B`) for Ferrous Link, monitor (`E7F4`) for
display/window/game/scene/clone/capture, and `E8B7` for everything else. The group row keeps its
`E76C`/`E70D` chevron.

**The state chip became the meta column.** Same text (`stateText`), same tone
(`synthetic` → `accent`, `error` → `warn`, otherwise `muted`), same `stateDetail` tooltip; it is
now 10 px mono in the 46 px column instead of a bordered pill. That removes a `Rectangle` + its
border per row and keeps the state where the mockup keeps its facts ("hidden", "3"). Priority:
engine state → `hidden` (own visibility, the mockup's word) → a group's member count (or `group`
for an empty group) → the kind's first word. The bridge carries no resolution or level, so the
column never invents one; a long state elides and the tooltip has the engine's own text.

**The lock is the sheet's stroke key.** A `Shape` holding one `ShapePath` with the `lock` path
from `ui-chrome.html` §05 (the body's `rect rx 2` written as arcs so the shackle and the body
share one path), drawn in the sheet's 24 × 24 viewBox and scaled 0.5 to land on 12 px with its
1.7 stroke (0.85 px on screen — the sheet's "the stroke does not get thicker at 12 px to fake
weight"). The slot is always there; the key is painted only when the row is locked
(`accent`) or while the pointer is over the slot (`muted`), so a free row keeps the mockup's empty
12 px column, and the slot is still a click target (with a 400 ms `Lock/Unlock <name>` tooltip)
for discoverability. The old MDL2 `E72E` character and the extra "locked" `Text` at the far right
are gone.

**The eye stays `muted`/`faint`.** The v4 page paints it `accent2` (cyan); `UI-REFRESH.md` §3.9
and C05 record the opposite decision (Broadcast's `accent2` is orange, and six saturated eyes
drowned the tally light), and the icon sheet says an icon never carries its own colour. It is
12 px now (was 16) to sit in the grid's 12 px column, `E7B3`/`E7B4`, `muted` when visible and
`faint` when hidden. **If the owner wants the mockup's cyan**, it is one `color:` expression —
flagged in "argue before merge".

**Hidden rows fade as a block.** `content.opacity` is `Theme.disabledOpacity` (0.4) when the
source is hidden or hidden by an ancestor, matching `.row.dim > *` and replacing the old
per-part `faint` juggling. The background, the 2 px selection bar, the focus ring and the drop
insertion line are outside that item, so a faded row still shows that it is selected and where a
drop would land. The mockup's 45 % is `Theme.disabledOpacity` (40 %) — a token, not a new
literal.

**Other drawing changes.** The name's own colour no longer switches to `faint` when hidden (the
fade does that now), so the selected/hovered name is `text` and the rest is `muted`. The
insertion line, the drop-into ring, the multi-select fill, the focus ring and the 90 ms colour
Behaviours are unchanged.

---

## `ui-qt/SourcesPanel.qml`

### Public surface — preserved exactly

| Kind | Names |
|---|---|
| properties (10) | `selectedSourceId`, `filterRows`, `selectedLabel` (readonly), `selectedIndex`, `rows` (readonly), `multiIds`, `dragFrom`, `dragTo`, `actionError`, `dockActive` |
| aliases (2) | `listView` → `sources`; `addMenu` → the `AddSourceMenu` |
| signals (3) | `dockCommand(string)`, `sourceSelected(real)`, `createSourceRequested(string)` |
| functions (29) | `filterName`, `refreshFilters`, `moveSelection`, `collapseKey`, `selectedRow`, `handleListKey`, `stepSelection`, `focusList`, `indexOfId`, `engineIndexOf`, `selectIndex`, `toggleMulti`, `groupTargets`, `showRefusal`, `groupSelected`, `newEmptyGroup`, `ungroupSelected`, `dropKind`, `commitDrop`, `selectId`, `addSourceKind`, `openAddMenu`, `stateFor`, `stateText`, `stateTone`, `removeSelected`, `beginRenameSelected`, `applyRename`, `toggleSelectedVisibility` |
| ids | `root`, `sources`, `rail`, `rowItem`, `rowMenu`, `addMenu`, `renameDialog` all kept; `filterSection` added |

Bodies of all 29 functions, the delegate's full property list and every signal handler are
unchanged. The only structural edits are inside the body `ColumnLayout`, the filter block and the
two error texts' margins.

### engineBridge — every binding kept

All 23 members the old file used are still used, with no additions and no removals (diffed by
token):

`sourceRows`, `sources`, `sourceStates`, `sourceConfig`, `activeSceneName`, `loaded`, `ready`,
`lastError`, `lastGroupId`, `canvasSize()`, `refreshSourceStates()`, `probe()`, `addGroup`,
`addSourceKind`, `groupSources`, `ungroupSource`, `setSourceParent`, `setSourceCollapsed`,
`setSourceVisible`, `setSourceLocked`, `moveSource`, `removeSource`, `renameSource` — plus the
`Connections { target: engineBridge; onCollectionChanged }` block.

Specifically: `rows` is still `engineBridge.sourceRows`; the filter chain is still parsed from
`engineBridge.sourceConfig(id)` (`video_filters` + `audio_filters`); the rail still reads
`sources.length` and `activeSceneName`; the empty state still reads `loaded` / `sources.length` /
`activeSceneName` and calls `probe()`; the 1 s visible-only `refreshSourceStates` timer is
unchanged.

### What changed and why

**The list owns the full width.** The old body column had `space4`/`space3` margins *and* the row
had its own 12 px inset, so a name started 24 px in. The row now owns the inset (C05), so the
`ListView` sits flush and `SourceRow`'s 12/8 does the padding. The filter block and the two error
lines each pad 12/8 themselves, so a source name and a filter name start on the same pixel.

**Rows stack.** `spacing: 0` instead of `space1`, per the mockup's `.rows`, and so
`rowHeight × n` is the real pitch for the drag.

**The filter section is drawn as the mockup does.** A full-width hairline, then a "Filters" kicker
(9 px, tracked, `faint`) with the count right-aligned, then 26 px rows: name left at 12 px
(`fontTable` 11, `text` when on / `faint` when off), `on`/`off` right-aligned at 8 px
(`monoFont` 9, `muted`/`faint`). No chevrons, no per-row border, no interaction (the chain is the
engine's config; the editor is the Filters dialog). The old "Filters — <source name>" header is
gone; the source's name is the header's hover tooltip, which keeps `selectedLabel` used and
answers "whose chain is this?" without spending a line.

**Error text.** Same two `Text`s, same conditions, now with `Layout.leftMargin/rightMargin` 12/8
to replace the margins the column no longer has.

---

## Argue before merge

1. **The eye's colour.** Mockup `accent2`, shipped `muted`/`faint` (§3.9, C05, and the icon
   sheet's "icons never carry a colour of their own"). Changing it is one line in `SourceRow`.
2. **The kind glyphs are still MDL2.** The icon sheet is the approved stroke set, but adopting it
   here means the glyph, the chevron and the eye in the same row (and every other panel still on
   MDL2, e.g. the wave-3 Controls dock), or three `Shape`s per row. The lock is the one the task
   asked for in the sheet's style; if the sheet lands as a shared component, these four texts
   become that component and this row gets one item lighter.
3. **Literals in the grid.** `46` (meta column), `26` (filter row) and the lock's `24`/`0.5`
   viewBox are the mockup's numbers and the icon sheet's viewBox; `Theme.qml` has no token for
   any of them. Everything else is `Theme.*`.
4. **No 4 px panel gutter.** The mockup pads the list 4 px inside the dock; C05's 12/8 row inset
   has been the shipping convention and is what the grid uses, so the selection fill still touches
   the dock edges.
5. **The filter header is sentence case**, 9 px tracked `faint` (the old header's recipe and the
   kit's kicker), not the mockup's uppercase `.kicker` — one `toUpperCase()` away if preferred.

---

## Checks run (static only)

* `qmlformat` on both files: exit 0 (they parse).
* `qmllint` against a temp copy of the whole `ui-qt` module with a generated `qmldir`:
  `SourceRow.qml` — **0 warnings**; `SourcesPanel.qml` — 59, all `unqualified access` on
  `engineBridge` (a C++ context property qmllint cannot resolve). The shipping
  `SourcesPanel.qml` in the same harness produces the same 59 and the same two `Theme` mentions in
  the filter delegate, so this lane adds no new lint class. The shipping `SourceRow.qml`'s one
  `Quick.layout-positioning` warning (`height: 16` on the state chip inside a layout) is gone
  with the chip.
* Surface diff: no property, signal, alias or function dropped from either file, and all 23
  `engineBridge` members are identical; the only ids that disappeared are `grip` and `kindText`,
  whose elements the grid removes (table above).

## What to run after applying

1. `ui-qt\build\ferrous_qt.exe --verify-smoke --verify-from A --verify-to B --verify-dir …` for the
   sources block, then the full `--verify` before a merge: the keyboard case, the group/drop
   cases (`commitDrop`, `collapseKey`, refusal text) and the a11y tab walk all read the panel.
2. Look at the three dock widths in Graphite / Glass / Broadcast: name ellipsis at depth 2, the
   46 px meta with `restarting 2`, a locked row's accent key, a hidden row's fade, and the filter
   rows under a 3-filter source.
3. `pwsh -File tools/gpu-probe.ps1 -Launch` before/after: the row trades ~7 drawables (grip
   strokes, kind badge, state chip, the extra lock glyph) for 1 (`Shape` lock), and no binding
   or layer was added, but `GPU-BUDGET.md` wants the number.

## The three references that must keep working

1. **`sourcesPanel`** — `Main.qml:1380` inside `KDDW.DockWidget { uniqueName: "sources" }`, bound
   with `dockActive`, `selectedSourceId`, `onSourceSelected`, `onDockCommand`,
   `onCreateSourceRequested`; also `root.panelFor("sources")` (`Main.qml:900`).
2. **`sourcesPanel.stateText(id, false)`** — `Main.qml:5959` and the fixture setup around
   `Main.qml:5894`.
3. **`sourcesPanel.addMenu`** — the `property alias addMenu` (`Main.qml:5794-5805`, `6079-6086`,
   `6529-6558` read `addMenu.rows` and call `addMenu.close()`).

Also still exercised, kept verbatim: `listView` + `focusList` + `stepSelection` + `selectedIndex`
(the keyboard and a11y cases), `selectId`, `selectIndex`, `indexOfId`, `commitDrop`,
`collapseKey`, `groupSelected`, `ungroupSelected`, `multiIds`, `actionError`,
`beginRenameSelected`, `applyRename`, `toggleSelectedVisibility`, `addSourceKind`, `openAddMenu`.
