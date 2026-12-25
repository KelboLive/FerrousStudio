# OBS plugin/source UI — lane result

Lane: import dialog, plugin property form, source picker, Add Source menu, Source editor hand-off.
Owner directive: finish the OBS integration UI promised by `docs/mockups/ui-source-editor.html` §2 and
`docs/mockups/ui-recovery.html` §2 inside the beta's "OBS plugin UI" item.

**Status: authored, not built.** This lane was not allowed to run `cmake`, `git` or `ferrous_qt.exe`.
Evidence in hand is static: `qmlformat` parses all five files (exit 0) and `qmllint -I ui-qt` reports
only the expected module-less `Theme` members plus the `ScrollView.contentItem` /
`Qt.application` warnings the editor already had. Every geometry claim below is arithmetic against
the mockup CSS, not a capture.

## Files changed

| File | Change |
|---|---|
| `ui-qt/ObsImportDialog.qml` | Rewritten to the mockup's two-pane import frame and its report state. |
| `ui-qt/ObsPropertyForm.qml` | Group collapse, disabled/read-only reasons, inline numeric validation, secret reveal, empty-list and host-down states, a11y names. |
| `ui-qt/SourcePicker.qml` | Generic loading/error/empty blocks for enumerated lists, Refresh only where it does something, filter cursor safety, clear-search, a11y names/descriptions. |
| `ui-qt/AddSourceMenu.qml` | OBS host state on the OBS row (still activatable into the picker), real catalog-empty state with Refresh, accurate menu height, cursor preservation across rebuilds. |
| `ui-qt/SourceEditor.qml` | Plugin sources drop the dead whole-source Revert/Apply row, say what writes instead, and explain the tree that appears only after Create. The 12/8 body inset, 1.45 line height and the identity header owned by `PropertiesPanel` are untouched. |

## 1. Import dialog (`ui-recovery.html` §2)

Frame: 900 × 640 (`FerrousDialog` header/footer raised to 56/56 for this dialog, the mockup's
`.dhead`/`.dfoot`), 300 px scene column, 24 px scene rows, 26 px item rows, 44 px mapping rows.

* **Detection strip** (48 px): availability dot, `detectText`/`Previewing <path>`, the "no file is
  written to the OBS folders" sentence, Scan folder… / Browse file… (disabled with a tooltip when
  the bridge is absent).
* **Progress strip** (28 px): Detect → Preview → Import with dots from real state
  (`installFound`, `hasReport`, `importState`), plus the busy/error/report word on the right. No
  spinner or animated bar: a modal repainting at 60 Hz is against `GPU-BUDGET.md`.
* **Scene tree** (left): built only from `obsImportBridge.sources` grouped by `scene`. Scene rows
  carry a tri-state key over their items; item rows carry checked/empty plus the result word. A
  row is selectable for **review** and the selected item's `scene / item`, `obsKind → ferrousKind`,
  result and the importer's reason/notes are printed under the tree.
* **Honest selection** (stated, not implied): `ObsImportBridge` has no selection list — it imports
  the whole previewed collection. The keys therefore report state, are not clickable, and the line
  under the tree says exactly that plus how many of how many import.
* **Review pane** (right): the mockup's decision headline (`N scenes · M sources · K unsupported`),
  chips (scenes, items, mapped, bridged, dropped, skipped, warnings), then the per-item mapping
  (`scene · obsKind → ferrousKind · reason`) with an imported/bridged/dropped chip per row, then
  warnings and the skipped list with **Show skipped**.
* **Bridged vs dropped**: one word from the bridge's own data — `mapped` → imported, `bridged` →
  bridged (kept with settings, renders on OBS libobs), otherwise dropped. The summary counts all
  three; the tree's key is empty for a dropped row.
* **Report mode**: after `confirmImport()` the same dialog switches to `PER-ITEM RESULT`, the
  footer's Import key becomes a disabled `Imported`, and the footer text is `importText` (the
  bridge's own sentence). `Clear preview` still resets.
* **Final "what will be imported"**: headline + chips + the footer's `→ N scenes · M sources`
  pill, all read from `counts`, never recalculated.
* **Error/progress states**: bridge unavailable (summary card turns amber with `detail`, every
  action disabled with the reason in its tooltip), `reportError`, `importState === "failed"`,
  busy reading, no preview yet, empty collection.
* **Name conflicts are absent, not faked**: the importer has no conflict model, so Rename / Merge /
  Skip rows are not drawn; the summary says so in one line.

## 2. Property form (`ui-source-editor.html` §2)

* Header: `OBS PLUGIN`, type id, `host <pid>`, Refresh (says `Refreshing…` while in flight).
* Schema conditions: `visible:false` is still dropped before the list is built (row absent);
  `enabled:false` disables **and** dims the row and prints "disabled by the plugin · the ABI sends
  enabled:false, not a reason"; `readonly` fields say "read-only in the plugin's schema" and are
  kept. Range rows pass the same reason to `TransformRow`, which already dims and tooltips it.
* Groups are sections with a chevron, a child count and a hairline; clicking (or Space/Return on
  the focused header) collapses the group's children out of the list. Per form, not stored — a
  reply keeps the state, a new source does not. Its slider label is now the property key, so the
  slider has an accessible name and the key is not printed twice.
* Numeric entries validate inline: a non-number or out-of-range value turns the field amber, prints
  `not a number — kept X` / `out of range A – B — kept X`, writes nothing and restores the stored
  value. Nothing is silently coerced.
* Secrets: a password row keeps `TextInput.Password` and gains a local reveal key (`eye`/`eye-off`)
  — local UI state only, so it cannot write or log the value.
* Colour, slider (scrub chip + rail), button, list, path+`Browse…`, multiline, info and
  font/other rows are unchanged in kind coverage; a list whose `items` are empty now says the
  plugin offered no choices and the stored value is kept instead of drawing an empty combo.
* OBS "no editor": `font` and `other` stay read-only rows that name the missing capability; a
  host that is down draws the mockup's panel G statement ("the tree is the host's answer, and there
  is no host to ask") under the banner, then the Retry/Refresh pair.
* Every label-bearing control now carries an `Accessible.name`; the inline validation message is an
  `AlertMessage`.

## 3. Source picker

* Search for every list that can be long (`windows`, `cameras`, `scenes`, `collection_items`,
  process-name lists, OBS types, or any list over five rows), with a clear key that appears only
  while a filter is set.
* Filtering drops section headers whose rows all filtered out and — new — moves the keyboard cursor
  to a real row, so Enter can never activate a row that is no longer on screen.
* States: OBS host block (unchanged: state word, reason, how to fix it); a generic block for
  enumerated lists from `deviceListStates` (loading, error, ready-and-empty) with Refresh; **no
  Refresh for collection-backed lists**, whose rows are already current (that key used to be a
  no-op); an empty-state pair that distinguishes "the engine returned nothing" from "no match for
  X" and offers Refresh / Clear search respectively.
* a11y: dialog role/name/description, list name with the filtered count and a key description, row
  names (label + detail), search field name, Refresh/Clear names.

## 4. Add Source menu

* The OBS row (detected from the catalog field's `source: "obs_plugins"`, so no kind is named) now
  shows the host's own state: `needs OBS` / `host error` plus the reason ("ferrous-obs-host is
  missing beside the app", "OBS Studio isn't installed…", the host's message). **It stays
  activatable on purpose**: activating opens the type picker, the only surface that carries the
  full reason and the Refresh key. A disabled row would hide the explanation the plan wants shown
  (`PLAN-OBS-PLUGIN-HOST.md` §2.3).
* Empty states: engine starting, no catalog at all (with `sourceCatalogStatus` and a Refresh that
  calls `refreshSourceCatalog()`), and no match for the search (with Clear).
* The popup height is now computed from the rows (sections 24 px, kinds 48 px) instead of
  `40 px × rows`, so a filtered menu does not show a clipped last row. A device-list or host-state
  rebuild keeps the keyboard cursor on the same row.
* The native `plugin` row keeps its existing disabled-with-reason state (the `plugins` enumeration
  does not exist).

## 5. Deliberately not built (capability gaps, stated in the UI)

| Mockup element | Why absent | Where the UI says so |
|---|---|---|
| Per-scene / per-item import selection, All/None | `ObsImportBridge::confirmImport()` imports the whole previewed document; no selection parameter | tree hint + summary line |
| Rename / Merge / Skip conflict rows | the obsimport crate has no conflict model and reports no conflicts | summary card line |
| Staged plugin footer ("Apply 3 changes") | `writeObsSetting` writes one key at a time; batching would be three merged patches, not the mockup's single update | the form writes immediately; SourceEditor says "each plugin row writes its own key" |
| OBS font picker, `other` editors | `ferrous_obs_properties_json` exposes no editor for them | `font:` / `OBS type N · no editor for this type` rows |
| Import animation / spinner | continuous repaints in a modal (GPU budget) | static step line + busy word |
| Retry in the catalog editor | only the plugin form owns a retryable worker | SourceEditor keeps Re-pick only |

## 6. What needs building and testing

Build (main session): `cmake --build ui-qt\build` after deleting `ui-qt\build\.rcc\qmlcache`
(the Qt cache trap in `HANDOFF.md` §2). Then:

```powershell
$env:QT_ASSUME_STDERR_HAS_CONSOLE = "1"
ui-qt\build\ferrous_qt.exe --verify-smoke --verify-from A --verify-to B --verify-dir ui-qt\build\verify
ui-qt\build\ferrous_qt.exe --verify --verify-dir ui-qt\build\verify
```

Existing cases that must pass unchanged (state assertions, screenshots will differ in layout):
142–148 (OBS import fixture, preview, unsupported rows, three theme shots, confirm, live scenes),
287–289 (Add Source menu), 303–306 (monitor/window pickers), 312–329 (OBS types, add row, create,
property form `rows.length === 15` + all eleven kinds + hidden row skipped + disabled node, click,
not-running banner + Retry, coalescing, settings patch), 330–332 (a11y contrast/focus walk),
340/341 (OBS import Escape).

Proposed new cases (next free numbers are 445+):

* **445 import counts/summary** — with the fixture preview open: `obsImportDialog.count("items")`
  equals `obsImportBridge.counts.items`; `bridgedCount + droppedCount` equals
  `obsImportBridge.sources.length - mappedCount`; `selectionNote()` contains "whole"; the footer
  destination pill reads the same counts.
* **446 tree grouping/selection** — `buildTree()` length equals distinct scenes + item count; each
  section's `imports` equals the number of its rows with `mapped || bridged`; tapping the second
  item sets `selectedRow` and the detail line reports its `obsKind` and result; Down from a section
  lands on an item, never on a header.
* **447 report mode** — after `confirmImport()`: `reportMode`, the Import key disabled and reading
  "Imported", the mapping header `PER-ITEM RESULT`, `headline()` starts with `reportName`.
* **448 picker device states** — inject device lists with `injectDeviceListsForVerify`: assert
  `listState` loading → error → ready-empty produces `deviceTitle()`/`deviceWarn()` accordingly;
  for `scenes`, `refreshable` is false and no Refresh button is reachable.
* **449 property form interactions** — collapse `advanced`: `rows.length` 15 → 14 and the group row
  remains; expand → 15. Type `abc` in the `width` entry: no `writeObsSetting` call (check
  `lastObsPatch`), `row.entryError` non-empty and the field `invalid`. Toggle `secret` reveal:
  `echoMode` Normal → Password. The disabled fixture row prints `disabledNote`.
* **450 Add Source OBS row** — inject an OBS snapshot with `state == "not_found"`: the OBS row's
  `state` is `needs OBS`, `enabled` stays true, `help` contains the reason; activating it opens the
  picker (the status block shows the same reason).

## 7. Risks

* **No runtime evidence.** Two parse-level defects were caught and fixed here (`int` used as a
  function parameter name — a QML reserved word; multi-argument `String.arg`), but layout,
  binding loops, focus order and paint order need a real run. Every earlier batch in this repo
  needed at least one geometry correction from its first capture; expect the same here.
* **Import dialog width.** 900 px is the mockup's frame and the app's minimum window is 1100 px, so
  the 300 px tree plus the pane fits. Below ~820 px the right pane's chips wrap (they are a `Flow`)
  and the 84 px summary card can clip; the app cannot reach that window width today.
* **Report mode reuses the preview rows.** The importer's per-item status is the same before and
  after `setCollectionJson`; the dialog does not claim a second measurement (no "merged"/"renamed"
  words). If the crate later reports those, add them to the chip set.
* **Group collapse is per form, not stored** — a source switch resets it. That is the mockup's
  decision; do not "fix" it into the collection.
* **`ObsPropertyForm.rows` order/size is pinned by verify 320.** Collapse is the only path that
  changes the count, and nothing collapses by default. Any future filtering must keep the fixture's
  15 rows.
* **Menu rebuild on `deviceListsChanged`.** The Add Source menu now rebuilds when device lists or
  the OBS host state change; it preserves the cursor, but the model is replaced, so hover is lost
  for one frame. If that reads badly on hardware, drop that connection and refresh the OBS word
  only on open.
* **`TransformRow` label.** Range rows now print the property key as the row label (the mockup's
  `.tr .lr .lb`). If the key is cryptic (`custom_width`), the description line under it carries the
  readable text; a human label would need an ABI field that does not exist.
* **File pickers are native** (out of scope like every other dialog); the property form's
  `Browse…` still routes through `FileDialog`.

## 8. Follow-up needed outside this lane (no Rust edited here)

For the full mockup selection/conflict story, `ferrous-obsimport-ffi` + `ObsImportBridge` need:
a selection list (scene/item ids) accepted by the preview and honoured by `confirmImport()`, an
explicit conflict policy (`rename` / `merge` / `skip` per row) and a per-item result that names the
chosen outcome. Only then do the tree keys become controls and the conflict rows get a home. The
dialog is already shaped for it: `buildTree()` is built from the report's rows, so a `selected` /
`outcome` field per row is enough to make the keys live and the summary counts change.
