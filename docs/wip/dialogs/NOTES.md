# Properties and Filters as dialogs — implementation notes

**Status:** new components, written for `docs/wip/dialogs/`. Nothing references them yet; they are not in
`ui-qt/CMakeLists.txt` and no shell code imports them.

| File | Replaces | Design sources |
|---|---|---|
| `SourcePropertiesDialog.qml` | the Properties dock (`PropertiesPanel.qml` tab 0, which hosts `SourceEditor`) | `docs/mockups/ui-vertical-studio.html` ("Properties is a dialog, not a dock"), frame from `docs/mockups/ui-chrome.html` §02 |
| `FiltersDialog.qml` | the Filters dock (`FiltersPanel.qml`) | `docs/mockups/ui-vertical-studio.html` ("Filters is a dialog too"), chain/enable key/A-B/picker from `docs/mockups/ui-editing-docks.html` §1 |

Drop both files next to `Theme.qml` in `ui-qt/` to build them; each resolves `Theme`, `FerrousButton`,
`FerrousField` (and `FilterParamRow` for Filters) as siblings, the same way every other shell component does.
No import beyond QtQuick / Controls / Layouts (6.8.3).

Both are `Popup`s with `closePolicy: Popup.NoAutoClose`: **Esc, Return and the header ✕ are the only ways to
close**, handled by `Shortcut`s and the footer, so a stray click outside never throws away a draft. `Esc` is
`StandardKey.Cancel`, `Return` is the window shortcut the rest of the shell uses (so it accepts from a focused
field too, exactly as `FerrousDialog` does).

## The rule both dialogs obey

**Neither file reads a bridge.** There is no `engineBridge`, no `filtersBridge`, no `ferrous_*` call and no
`Connections` to a bridge: the caller passes models in, the dialog passes intents out. Everything a dialog
needs that only the engine knows (the source's name, the chain rows, the frame cost, a preview frame) arrives
as a property.

## SourcePropertiesDialog

52 px header (title 16/600, optional subtitle 11 muted, a source chip, a kind chip, a 24 px ✕), a flush body
slot, 52 px footer (Cancel left, quiet note, OK right).

### Caller data

| Property | Type | Default | Meaning |
|---|---|---|---|
| `title` | string | `"Properties"` | header title |
| `subtitle` | string | `""` | quiet second line (id, address, engine error) |
| `sourceName` | string | `""` | header chip; hidden when empty |
| `kindLabel` | string | `""` | kind chip ("video capture"); hidden when empty |
| `footerNote` | string | "Changes stage until OK · Cancel leaves the source as it was" | middle of the footer |
| `footerNoteWarn` | bool | `false` | draws the note in the warn colour (engine error) |
| `editor` | var | `null` | the staged editor; defaults to the body slot's first child |
| `firstField` | var | `null` | explicit focus target; falls back to the first editable text input in the editor |
| `closeOnApply` | bool | `true` | set false to keep the dialog open until the bridge confirms |
| `bodyPadding` | int | `0` | extra padding around the body slot (the editor owns its own; `SourceEditor` uses `Theme.pad`) |
| `headerHeight` / `footerHeight` | int | `52` | the frame's measured heights |

`default property alias body` is the body slot. Usage:

```qml
SourcePropertiesDialog {
    id: propsDialog
    sourceName: root.sourceData.name
    kindLabel: root.sourceData.kindLabel
    editor: propsEditor
    onApplyRequested: root.afterSourceApplied()     // e.g. select/refresh
    onDiscardRequested: root.forgetDraft()
    SourceEditor {
        id: propsEditor
        anchors.fill: parent
        sourceId: root.selectedSourceId
    }
}
propsDialog.open()
```

### Staging protocol (duck-typed on `editor`, all optional)

| Member | Called when | Purpose |
|---|---|---|
| `canApply()` or `dirty` | every time the footer paints | is there a staged change to write? |
| `apply()` | OK, when `canApply()` is true | commit the draft — the **only** write path |
| `canCreate()` / `create()` | OK, when a new source is staged | the same footer serves Add Source |
| `reload()` | Cancel / Esc / ✕ | drop the draft and re-read what the engine stored |
| `focusFirstField()` | on open | exact focus placement; else the first `TextInput` in the tree |

`SourceEditor` already provides every one of these except `focusFirstField()` (see gaps below).

OK is never disabled: with nothing staged it closes without writing and without emitting `applyRequested()`,
so the primary is not a trap. The tooltip says which of the three it will do.

### Signals

`applyRequested()` — a staged change was written (or a source created); callers use it for what happens
*after* the write. `discardRequested()` — the draft was dropped; the engine was never touched.

## FiltersDialog

52 px header ("Filters", optional subtitle, source chip, add `+`, ✕), body = a 214 px chain column and the
selected filter's block, 52 px footer (chain cost left, status, Close, Apply).

### Caller data

| Property | Type | Default | Meaning |
|---|---|---|---|
| `title` / `subtitle` / `sourceName` | string | `"Filters"` / `""` / `""` | header |
| `rows` | array | `[]` | the chain — `FiltersBridge::rows` verbatim |
| `selectedIndex` | int | `-1` | the filter whose params are shown; on open it is clamped to the first row |
| `kindGroups` | array | `[]` | the add picker — `FiltersBridge::kindGroups` verbatim |
| `maxChain` | int | `64` | `FiltersBridge::maxChain`; disables `+` when reached |
| `frameCostMs` | real | `-1` | −1 or NaN = not measured ("frame cost not measured", never `0.00`) |
| `dirty` / `valid` | bool | `false` / `true` | `FiltersBridge::dirty` / `valid`; Apply = `dirty && valid` |
| `statusText` / `statusWarn` | string / bool | `""` / `false` | `lastError`/`status`, warn when either is bad |
| `previewBefore` / `previewAfter` | string | `""` | frame URLs for the A/B split (either may be empty) |
| `firstField` | var | `null` | explicit focus target |
| `closeOnApply` | bool | `true` | keep open until the bridge confirms, if false |

### Row and param shapes (unchanged from `FiltersBridge::rows`)

```
row   { index, id, label, category, enabled, summary, incomplete, valid, error,
        describeError, params: [param], hasAdvanced, advancedOpen, editable }
param { id, label, kind, value, default, min, max, step, decimals, unitSuffix,
        options, advanced, set, error, swatch, nonEmpty, help }
```

`FilterParamRow` renders each param (bool/int/float/text/path/color/enum/rgb), including its own per-param
reset. `advancedOpen` decides whether `advanced: true` params show.

### Signals (all intents; the caller's chain model is the only state)

| Signal | Caller maps to |
|---|---|
| `addRequested(kindId)` | `filtersBridge.add(kindId)` |
| `removeRequested(index)` | `filtersBridge.remove(index)` |
| `moveRequested(from, to)` | `filtersBridge.move(from, to)` |
| `enabledRequested(index, enabled)` | `filtersBridge.setEnabled(index, enabled)` |
| `paramEdited(index, paramId, value)` | `filtersBridge.setParam(index, paramId, value)` |
| `resetRequested(index)` | reset that filter's params to their schema defaults |
| `advancedRequested(index, open)` | `filtersBridge.setAdvanced(index, open)` |
| `selectRequested(index)` | (nothing — the dialog already selected it; for logging/analytics) |
| `applyRequested()` | `filtersBridge.apply()` |
| `closeRequested()` | `filtersBridge.revert()` — Close is the discard |

Methods: `open()`, `dismiss()`, `apply()`, `select(index)`, `openPicker()`, `costText()`, `focusFirstField()`.

### What is in the body

* **Chain** (214 px): 28 px rows, 2 px pitch, grip `⋮⋮` (drag, or Alt+↑↓) → 24 × 20 power key → name
  (12 px, faint when bypassed) → category in 9 px mono. Selected row = 2 px accent bar + 14 % accent wash.
  Invalid rows carry a 1 px warn border. Add button under the chain.
* **Selected filter**: label, `enabled`/`bypassed` chip, Reset, Remove; the A/B split (16:9, A left 52 % /
  B right 48 %, 1 px accent divider, `A · ORIGINAL` / `B · FILTERED` at 9 px mono) with an honest
  "No preview frame for this chain yet." when the caller has no frames; the params (`FilterParamRow`); the
  More/Fewer advanced toggle; the row's error or "incomplete" line.
* **Add picker**: 280 px popup under the header `+`, search field (focus on open), category sections, `USED`
  tag, ↑↓ move / Return add, `shown n of m`. The dialog's Esc/Return shortcuts are disabled while it is open so
  the picker owns those keys.
* **Empty chain**: "No filters" + what a filter does + Add filter + the draw-order note (no warning colour,
  no banner — an empty chain is not an error).

### Staging

The dialog never edits `rows`. Reorder, enable, param edits and removal are emitted; the caller's local chain
(`FiltersBridge` keeps one per media) updates and the new rows flow back in. `Apply` validates and writes both
chains once; `Close`/Esc discards. A param edit that ends with the same value is a no-op for `dirty`, because
`FiltersBridge::dirty()` diffs the local chains against the engine's — worth knowing because
`FilterParamRow`/`SettingsDragSpin` commits on focus loss.

### Deliberate deviations from the mockup

* The dashed "+ Add filter" row is a solid `FerrousButton`: QtQuick has no dashed border on `Rectangle`, and a
  hand-drawn dash pattern is not worth a custom paint for one row. The header `+` is the primary add affordance.
* The header count chip ("3") is omitted — the count is already in the footer's cost line, and repeating it in
  the header made the 52 px header crowded with two chips plus two buttons.
* Body padding is 16 px (`Theme.space5`) rather than the frame spec's 20 px, which has no token.

## What the mockups ask for that the bridges do not expose

1. **The chain's frame cost — `"2 filters · +0.42 ms per frame"`.** Nothing supplies it. The filters ABI's
   `describe` returns `index, id, label, enabled, summary, incomplete, valid, error` per row and nothing about
   time; `FiltersBridge` exposes no cost property; `StatsBridge` reports the whole frame (render/encode), not
   the cost of one source's filter passes. So `frameCostMs` is caller data and defaults to `-1`, and the footer
   prints "frame cost not measured" rather than a made-up number. Getting it needs a per-row cost from
   `ferrous_filters_describe` (or a measured drain/GPU timer attributed per filter in the compositor) and one
   `Q_PROPERTY` on `FiltersBridge`; until then the number in the mockup is not paintable honestly.
   *This is the one piece of the mockup that has no data behind it.*
2. **The A/B preview is "the filter's real output, not a stock image".** The shared preview ring publishes the
   composed program frame only; there is no "this source, up to filter *k*" texture, and no pre-filter frame
   kept alongside it. The dialog takes two URLs from the caller (`previewBefore`/`previewAfter`) and draws the
   honest empty line when they are missing. Producing them needs a dedicated render-to-texture of one source's
   chain into two rings (a GPU pass — `GPU-BUDGET.md` classifies that as needs-proof), so it should not be
   smuggled in behind the dialog.
3. **Video vs audio chain.** `FiltersBridge` holds one chain per media and a `media` switch; the dialog shows
   one chain and, per the mockup, has no switch in its header. The caller opens it for the media it wants
   (or adds the `FerrousSegmented` to the body later). Not a bridge gap — a scope decision to keep the dialog
   matching the mockup.
4. **`SourceEditor` needs two small additions to make staged-only honest** (component, not bridge): its own
   footer's Apply/Revert row still writes directly, so a hosted editor shows two commit paths. It needs a
   `showActions`/`footerSlot` switch (or the dialog's footer should become the editor's only footer) plus a
   `focusFirstField()`/`firstFieldItem` alias for the exact "focus starts in the first field" behaviour. Today
   the dialog finds the first editable `TextInput` itself, which works but is a search, not an API.

## Measured details and tokens

* Frame: 52 px header + 1 px rule + body + 1 px rule + 52 px footer (`ui-chrome.html` §02), `Theme.radiusPanel`,
  1 px `Theme.border`, 55 % `Theme.scrim`, three stacked shadow quads (no blur pass — the GPU budget).
  Body padding is `Theme.space5` (16 px): the frame spec's 20 px has no token.
* Every `font.pixelSize` is an integer token (`Theme.fontMicro` 9 and up); no literal sizes.
* Chain: 214 px column, rows 28 px (`Theme.controlMd`) + 2 px (`Theme.space1`), grip 14 px, key 24 × 20,
  chips 20 px pills (`Theme.pill`), A/B 16:9, params 300 px at the default 560 px dialog width.
* The only non-token numbers are measured design dimensions (52 / 214 / 280 / 220 / 24 / 20 / 14 / 180) and
  they are integers.

## How these were checked (no build, per the task)

* `qmllint` 6.8.3 on both files with the sibling components present: no syntax errors and no warnings other
  than the `Theme` singleton members, which qmllint cannot resolve in a scratch copy with no module/qmldir
  (`Theme` is registered by the real build). `FiltersDialog.qml` sets `pragma ComponentBehavior: Bound` — a
  deliberate first for the shell, because its delegates carry their model explicitly
  (`required property var modelData`) instead of relying on injected context properties; that is why it is
  otherwise warning-free where `FiltersPanel.qml` is not.
* A throwaway harness in the OS temp directory (not in this repo) instantiated both dialogs with stub data and
  drove the paths in `main.qml` timers: both open, `focusFirstField()` returns true for each, OK with a staged
  change calls `apply()` then `applyRequested()` then closes, OK with nothing staged closes without a write,
  Cancel calls `reload()` and restores the staged value, the picker lists the groups and `chooseKind()` emits
  `addRequested("color_correction")`, Apply/Close on the Filters dialog emit and close. No TypeError, no binding
  loop, no `font.pixelSize` warning.
* Not exercised headlessly: the Esc/Return shortcuts, the grip drag and the visual states (hover/focus rings).
  They use the documented stock mechanisms (`Shortcut`, `MouseArea` + `mapToItem`, `Theme.hover`/focus widths).
