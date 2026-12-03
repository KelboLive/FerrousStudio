# Ferrous dock layout → KDDockWidgets 2.5.1 migration spike

**Verdict:** the saved Ferrous layouts convert cleanly to KDDockWidgets' `LayoutSaver`
JSON for every feature Ferrous actually uses — tab groups, horizontal/vertical splits,
shares, active tabs, floating windows and closed docks. The converter in this directory
generates layouts that pass a structural mirror of KDDW 2.5.1's validator. What does not
map is everything Ferrous never serialises (reopen anchors) or KDDW has no concept of
(viewport insets, tab scroll, collapsed leaves).

The important caveat: **KDDW's JSON is a projection, not a document format.** It embeds
absolute pixel geometry, screen metadata, internal frame ids and depth-first item indices,
and `LayoutSaver::Layout::isValid()` rejects any layout whose `serializationVersion` is not
exactly 3 in 2.5.1. It is safe to generate *from* the Ferrous model; it is a poor thing to
treat as the canonical long-lived user layout. The plan output exists so the project can
keep its own model and project it into KDDW programmatically if that becomes necessary.

This spike did **not** run a KDDW restore. `qt-dock-spike` owns the restore demo. Here the
proof is: RON parse → neutral plan → KDDW JSON → structural validation, plus a documented
round-trip plan for the demo to execute.

## Files

| File | Purpose |
| --- | --- |
| `convert_layout.py` | RON parser, preset generator, plan emitter, KDDW emitter, structural validator. Stdlib only. |
| `sample.json` | Read-only copy of `%APPDATA%\Ferrous Studio\profiles\Default.json` used for the run. |
| `out/current.*` | Conversion of `sample.json` (`ui.layout`). |
| `out/default-*.{kddw,plan,envelope}.json` | Generated first-launch defaults for all five Ferrous presets. |
| `out/floating-test.*` | Synthetic fixture covering a `Surface::Window` (floating group), absent from the sample. |
| `out/floating-test.ron` | That fixture's RON. |
| `out/grid-test.*` | Synthetic fixture covering `GridNode` + collapsed/scroll/tab-bar-hidden flags, i.e. the lossy/approximated paths. |
| `out/grid-test.ron` | That fixture's RON. |

## Inputs

- `app/src/layout.rs` — node grammar, presets, `layout_rev` migrations, Simple/Advanced
  parking, anchors, close/open/float behaviour.
- `egui_stack` 0.31.1 (`~/.cargo/registry/.../egui_stack-0.31.1`) — the actual serde shape
  (`DockState`, `Surface`, `Tree`, `LeafNode`, `LinearNode`, `GridNode`, `WindowState`).
- KDDockWidgets **v2.5.1** at `D:\KDDockWidgets` — `src/LayoutSaver.cpp`,
  `src/core/LayoutSaver_p.h`, `src/core/layouting/Item.cpp`, `src/core/Group.cpp`,
  `src/core/DockWidget.cpp`, `src/core/Position.cpp`.
- A real layout saved by the current build (`sample.json`), plus
  `qt-dock-spike/shots/ferrous-layout.json` as an example of KDDW's own output from the
  same version.

The sample is the **Simple** preset with `simple_mode: true`, `layout_rev: 2`,
`advanced_layout: null`; it has no floating windows and seven closed docks.

## Mapping table

| Ferrous / RON | KDDW 2.5.1 representation | Rule | Loss |
| --- | --- | --- | --- |
| `Dock` enum tab | `DockWidget.uniqueName` | `Dock::id()`: `preview`, `scenes`, … (converter registry mirrors `layout.rs`) | — |
| `Dock::title()` | `DockWidget` title | Set when the dock is created; `LayoutSaver` stores no titles | Dynamic labels (`Properties ‑ <kind>`, `Vertical ‑ WxH`) must be re-applied with `setTitle()` at runtime. |
| `Dock::Custom(u32)` | `custom-<id>` uniqueName | Title from `ui.custom_docks[id].name` | C++ dock factory must use the same convention; sharing `Dock::id()` = `"custom"` would collide. |
| `Leaf((tabs:[…]))` | one `Group` frame + one `DockWidget` per tab | Tab order preserved in `frames[id].dockWidgets` | — |
| `Leaf.active` | `frames[id].currentTabIndex` | Clamped to `0` if out of range | Invalid indices lose the active tab. |
| `Leaf.rect` | `frames[id].geometry` (window-relative) | Recomputed from shares on a canonical canvas | Saved rects are stale after resize/monitor change; they are **not** used for sizing. |
| `Leaf.viewport` | — | KDDW derives the body from its own tab bar | Per-leaf inset ignored (expected to differ by a few px). |
| `Leaf.scroll` | — | — | Tab-strip scroll position is not in `LayoutSaver`. |
| `Leaf.collapsed` | — | Converted expanded | KDDW has no collapsed leaf; no tab is lost. |
| `Leaf.tab_bar_hidden` | — | Converted with a visible tab bar | Ferrous forces tab bars visible (`app.rs`), so normally false. |
| `Linear(dir:Horizontal)` | `ItemBoxContainer` `orientation: 1` | Same child order | — |
| `Linear(dir:Vertical)` | `ItemBoxContainer` `orientation: 2` | Same child order | — |
| `Linear.shares` (relative weights) | `sizingInfo.geometry` + `percentageWithinParent` | Geometry computed over `canvas − 5px×(n−1)`; KDDW recomputes percentage and rescales the root | Sub-pixel drift; 5 px is KDDW's `Item::layoutSpacing`. |
| `Linear.rect` | `sizingInfo.geometry` of the container | Recomputed; see above | — |
| `Linear.fully_collapsed` | — | Converted expanded | No collapse container. |
| `Grid` | nested horizontal/vertical splitters | `ceil(sqrt(n))` columns for `Auto`, or `Columns(n)`; column/row shares preserved | Approximate: a column resize no longer resizes the whole grid. Not used by any current preset. |
| `Surface::Main(tree)` | `mainWindows[0].multiSplitterLayout` | `uniqueName: "FerrousMain"` | — |
| `Surface::Window(tree, WindowState)` | `floatingWindows[i].multiSplitterLayout` | Frame `mainWindowUniqueName` is `""`; parent is `FerrousMain` | — |
| `WindowState.screen_rect` | `floatingWindows[i].geometry` / `normalGeometry` | Used as-is, clamped to a minimum; content height minus ~30 px title bar | egui points are treated as KDDW pixels; geometry ages badly across DPI/screens, so clamp on restore. |
| `WindowState.minimized` | `isVisible: false` + `windowState: 0` | Approximated | KDDW's minimized semantics differ from egui's. |
| Closed dock (absent from tree) | `closedDockWidgets` + `allDockWidgets` entry with no placeholders | All known docks are listed | **Reopen anchor is lost** (see below). |
| Open dock's panel mate | `allDockWidgets[].lastPosition.placeholders[0]` | `{mainWindowUniqueName, itemIndex}` (or floating index); `tabIndex: -1` like KDDW's own save | Only generated for docks open at conversion time. |
| `Layout.anchors` | KDDW `Positions` placeholders | Not serialised in RON at all | **No source data to convert.** |
| `focused_node` / `focused_surface` | — | — | Focus is runtime state. |
| `layout_rev` | envelope `source.layoutRev` | Carried as provenance; `rev < 1` replays “close Properties” | KDDW gets its own `qt_layout_rev`; the two clocks are separate. |
| Simple / Advanced | two projections + mode policy | Simple is a locked static default; Advanced is the persisted one | See policy. |
| `saved_layouts[name]` | one envelope/JSON per entry | Convert all at first launch | Named layouts must be converted independently. |
| `Preset::build()` | generated default KDDW layouts | `--preset ferrous|classic|analytics|vertical|simple` | Needed because a fresh profile has no RON. |

### What has no equivalent

- **Anchors.** `Layout::anchors` lives only in memory and is never serialised. If a dock is
  closed, the RON contains no record of the panel it should reopen into. KDDW placeholders
  can preserve this for docks that are *open* at conversion time, and KDDW preserves it
  itself when the user closes a dock in Qt. A migrated layout cannot recover anchors for
  docks that were already closed in egui.
- **Per-leaf viewport insets.** Derived from the egui tab bar; KDDW owns its tab bar.
- **Tab scroll state.** No `LayoutSaver` field; KDDW re-derives it.
- **Collapsed leaves / fully collapsed linear nodes.** No KDDW collapse container. They are
  expanded (lossless for tabs, lossy for the collapsed presentation).
- **Grid containers.** Approximated with nested linear splitters; order and shares survive,
  grid-wide resize coupling does not.
- **Simple/Advanced parking.** Not a tree feature; handled by the policy below.

## Converter usage

```pwsh
# Convert the live profile's current layout to all three artefacts
python qt-layout-spike/convert_layout.py `
  --profile "$env:APPDATA\Ferrous Studio\profiles\Default.json" `
  --format all --out-dir qt-layout-spike/out

# One artefact, explicit path
python qt-layout-spike/convert_layout.py --profile qt-layout-spike/sample.json `
  --format envelope -o qt-layout-spike/out/sample.envelope.json

# Generated first-launch default
python qt-layout-spike/convert_layout.py --preset ferrous `
  --format kddw -o qt-layout-spike/out/default-ferrous.kddw.json

# A bare RON string / file, or a saved-layout slot
python qt-layout-spike/convert_layout.py --ron-file layout.ron --format plan
python qt-layout-spike/convert_layout.py --profile p.json --which all --format envelope --out-dir out

# Built-in checks (presets, floating, corrupt inputs)
python qt-layout-spike/convert_layout.py --self-test -v
```

Options: `--which current|advanced|all`, `--layout-rev N` (for `--ron/--ron-file`),
`--canvas WxH`, `--window WxH`, `--screen WxH`, `--main-window NAME`, `--include-ron`,
`--no-validate`, `--report PATH`. Exit codes: `0` success/warnings, `2`
parse/conversion/validation failure.

### Output shapes

`--format envelope` (recommended for the app) wraps the raw LayoutSaver object:

```json
{
  "schema": "ferrous.layout-migration",
  "schemaVersion": 1,
  "generatedBy": { "tool": "convert_layout.py", "version": "0.1.0" },
  "target": { "kddwVersion": "2.5.1", "serializationVersion": 3, "mainWindow": "FerrousMain" },
  "source": {
    "kind": "profile",
    "profile": "…\\Default.json",
    "slot": "ui.layout",
    "simpleMode": true,
    "layoutRev": 2,
    "ronSha256": "eaa55c…d4ed",
    "ronBytes": 1549,
    "customDocks": []
  },
  "layout": { "serializationVersion": 3, "mainWindows": [ … ], … },
  "report": {
    "ok": true,
    "errors": [],
    "warnings": [],
    "unsupported": [ … ],
    "stats": {
      "groups": 5, "splits": 3, "depth": 2,
      "openDocks": 5, "closedDocks": 7,
      "floatingWindows": 0, "itemCount": 5
    },
    "validation": { "ok": true, "checks": [ … ], "errors": [] }
  }
}
```

`--format kddw` writes only the `layout` object, ready for
`LayoutSaver::restoreLayout(QByteArray)`. `--format plan` writes the neutral model:

```json
{
  "schema": "ferrous.layout-plan",
  "schemaVersion": 1,
  "canvas": { "width": 1440, "height": 820 },
  "main": {
    "type": "split", "orientation": "horizontal",
    "children": [
      { "share": 0.19, "node": { "type": "split", "orientation": "vertical", … } },
      { "share": 0.5994, "node": { "type": "tabs", "docks": ["preview"], "active": 0, … } },
      { "share": 0.2106, "node": { "type": "split", "orientation": "vertical", … } }
    ]
  },
  "floating": [],
  "closed": ["vertical", "properties", "stats", "performance", "tiktok", "tiktok-chat", "soundboard"],
  "notes": { "counts": { "viewport_insets": 5 }, … }
}
```

### Sample run

```
current: 5 open, 7 closed, 5 groups, 3 splits, depth 2, 0 floating
  wrote out/current.kddw.json
  wrote out/current.plan.json
  wrote out/current.envelope.json
```

Root shares are exactly the sample's `[0.19, 0.5994, 0.2106]`; the leaf frame order is
`scenes, sources, preview, controls, mixer`. Normalising away rects/source-node ids, the
`current` plan equals the generated `default-simple` plan — the sample really is the Simple
preset. The structural report is `ok: true`, with `anchors` (lossy) and `viewport_insets`
×5 (ignored) as the only entries.

KDDW JSON excerpt:

```json
{
  "serializationVersion": 3,
  "mainWindows": [{
    "uniqueName": "FerrousMain",
    "multiSplitterLayout": {
      "frames": {
        "g2": {
          "id": "g2", "objectName": "preview",
          "dockWidgets": ["preview"], "currentTabIndex": 0,
          "geometry": { "x": 277, "y": 0, "width": 857, "height": 820 },
          "mainWindowUniqueName": "FerrousMain", "options": 0, "isNull": false
        }
      },
      "layout": {
        "isContainer": true, "orientation": 1,
        "sizingInfo": { "geometry": { "x": 0, "y": 0, "width": 1440, "height": 820 }, … },
        "children": [
          { "isContainer": true, "orientation": 2, "children": [ … ] },
          { "guestId": "g2", "isContainer": false, "isVisible": true, … },
          { "isContainer": true, "orientation": 2, "children": [ … ] }
        ]
      }
    }
  }],
  "closedDockWidgets": ["vertical", "properties", "stats", "performance", "tiktok", "tiktok-chat", "soundboard"]
}
```

## Validation performed

`validate_kddw()` mirrors the checks that reject a layout in KDDW 2.5.1:

- top-level `serializationVersion == 3`;
- `mainWindows` non-empty, each `multiSplitterLayout.layout` non-empty;
- every container has `orientation ∈ {1,2}` and children, every leaf has a `guestId`;
- `frames` keys equal frame `id`s and the set of `guestId`s, per window;
- `currentTabIndex` in range, frame geometry positive, unique frame ids across windows;
- every `dockWidgets` name exists in `allDockWidgets`, no duplicate placement;
- `open ∪ closed == allDockWidgets`, `open ∩ closed == ∅`;
- floating windows name a real parent main window; their groups have empty
  `mainWindowUniqueName`;
- sizing percentages in `[0,1]`.

The self-test additionally checks preset shares (`0.19/0.5994/0.2106`), every preset
converts, a floating surface produces a wrapped root container, and the validator *rejects*
a bad tab index, a wrong serialization version and an open dock in `closedDockWidgets`.
The synthetic `grid-test` run reports `grid_approximated`, `collapsed_leaf`,
`scroll_state` and `tab_bar_hidden`, and still validates.

### Round-trip plan for the restore demo

1. Create `FerrousMain` and all `DockWidget`s (or a dock factory) before restoring.
2. `LayoutSaver(RestoreOption_RelativeToMainWindow).restoreLayout(bytes)` on
   `out/current.kddw.json`.
3. Assert: expected dock names, group count/tab order/active index, open/closed partition,
   split orientations, shares within ~2%, floating parent/geometry.
4. `serializeLayout()` again; compare **normalized plans**, not bytes. Frame ids, absolute
   geometry and screen info legitimately change.
5. Repeat at 100%/150% DPI and on a different screen size; floats should be clamped.
6. Negative cases: missing dock name, `serializationVersion: 2`, missing main window →
   restore must return false and the app must apply its fallback.

## Migration policy

### Storage

Keep the RON and add KDDW projections beside it — never replace `ui.layout` in place:

```text
ui.layout                 RON, egui fallback (unchanged, still versions with layout_rev)
ui.layout_rev             existing RON grammar/migration clock
ui.qt_layout              envelope: Advanced layout used by the Qt shell
ui.qt_layout_simple       envelope: static Simple layout (Simple mode is locked in egui)
ui.qt_saved_layouts       map<name, envelope> for named layouts
ui.qt_layout_rev          envelope/plan migrations (separate from layout_rev)
```

Each envelope records `kddwVersion`, `serializationVersion`, `sourceRonSha256`,
`sourceLayoutRev`, `origin` (`converted` | `default` | `user` | `fallback`), `savedAt` and
the raw layout.

### First Qt launch

1. If `ui.qt_layout` exists, is `origin != fallback`, and its KDDW/serialization versions
   match the linked library, restore it.
2. Otherwise choose a source:
   - `simple_mode == false` and `ui.layout` present → convert `ui.layout` (Advanced).
   - `simple_mode == true` and `ui.advanced_layout` present → convert that parked layout.
   - otherwise → generate the preset for the current mode (`simple` or `ferrous`).
3. Convert, validate, store with `origin: converted|default`, apply.
4. On failure: store the failure report, set `origin: fallback`, apply the default preset,
   keep the RON untouched, log/toast the failure. Never clear `ui.layout`.
5. Preconvert `ui.saved_layouts` into `ui.qt_saved_layouts`; a failed entry stays visible
   but disabled with its reason.

### User customisations

- Advanced: every KDDW save writes `ui.qt_layout` with `origin: user`. The RON stays frozen
  (the last egui layout). If the user returns to egui they see that older layout; this is
  the accepted cost of coexistence. A best-effort KDDW→RON reverse projection is possible
  for linear layouts but is not part of this spike and should be treated as lossy.
- Simple: `Layout::set_simple` deliberately resets to `Preset::Simple` and the UI locks
  dragging; the Qt shell should do the same with a generated static layout and not persist
  Simple edits. Switching Advanced → Simple saves the Advanced projection first; switching
  back restores it.
- Named layouts: KDDW saves into `ui.qt_saved_layouts`; keep the RON entry for egui. If the
  two diverge, the shell that saved last wins for that name.

### Version clocks

`layout_rev` cannot also version the KDDW JSON. It describes structural migrations of the
RON tree, while the KDDW JSON carries its own `serializationVersion` (3 in 2.5.1) and is
invalidated by library upgrades. Use `layout_rev` for the source, `sourceLayoutRev` inside
the envelope to remember which source revision was projected, and a separate
`qt_layout_rev` for envelope changes.

- `layout_rev` remains the RON schema/migration clock. On a bump:
  - if `qt_layout.origin == converted` (never edited in Qt), re-convert automatically;
  - if `origin == user`, do **not** overwrite silently; record `sourceLayoutRev` as stale
    and surface a "layout was customised in Qt" note.
- `qt_layout_rev` versions the envelope/plan itself.
- `kddwVersion` + `serializationVersion` version the projection. On mismatch, **discard and
  re-convert** (or use the default). Do not attempt to translate old KDDW JSON: 2.5.1
  hard-rejects any other `serializationVersion`, and version 3 is already the "new layout
  engine" generation. Pin the library version in the build.

## Unsaved layout / geometry problem

- A fresh install has `ui.layout = None`; there is nothing to convert. The first Qt launch
  must apply a generated default (`out/default-simple.*` when `simple_mode`, else
  `out/default-ferrous.*`) or build the same preset in C++. Do not write a synthetic RON
  just to have something to convert.
- KDDW saved JSON stores absolute `geometry` and `screenInfo`. Restoring it on another
  monitor, DPI or window size is only correct with
  `RestoreOption_RelativeToMainWindow` (which also skips the main-window geometry) and
  sensible float clamping. The converter therefore derives sizes from **shares**, not from
  the saved RON rects, and uses a neutral 1440×820 canvas.
- For converted layouts, prefer `RestoreOption_RelativeToMainWindow`; for user-saved KDDW
  layouts the same option keeps the dock proportions when the window changes size.
- Keep floats on-screen after restore: clamp `floatingWindows[i].geometry` to the available
  screen work area; KDDW does not guarantee this for a layout moved between screens.
- `screenSize` is metadata for relative restore. Do not treat it as authoritative.

## If KDDW's format becomes hostile

It is already somewhat hostile: unstable-by-version, absolute geometry, internal ids, and
`itemIndex` placeholders whose meaning depends on the exact leaf ordering. It works today
because 2.5.1 is pinned and the subset is small.

If the project needs durability across KDDW upgrades, make the **plan** (or the RON) the
canonical model and apply it programmatically:

1. Restore `ui.qt_layout` only when `(kddwVersion, serializationVersion)` matches.
2. Otherwise rebuild from the plan: create all `DockWidget`s, then walk the plan depth-first
   and use `MainWindow::addDockWidget(dw, location, relativeTo)` / `addDockWidgetAsTab` to
   reproduce splits and tab groups, then set splitter sizes from the shares; float the
   `floating` nodes with `setFloating(true)` + clamped geometry; close `closed` docks.
3. Use `LayoutSaver` afterwards only as a cache for exact float geometry and placeholders;
   regenerate it whenever the version changes.

The converter already emits the plan and keeps the source RON hash, so this path needs no
new parsing work — only a C++ applier.

## Reproducing

```pwsh
python qt-layout-spike/convert_layout.py --self-test -v
python qt-layout-spike/convert_layout.py --profile qt-layout-spike/sample.json --format all --out-dir qt-layout-spike/out
foreach ($p in 'ferrous','simple','classic','analytics','vertical') {
  python qt-layout-spike/convert_layout.py --preset $p --format all --out-dir qt-layout-spike/out
}
```

Nothing in this directory is tracked or committed; it is a Phase 1 spike only.
