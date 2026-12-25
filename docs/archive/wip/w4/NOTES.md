# w4 — Settings dialog restyle

**Status:** patch only. `settings.diff` (25 hunks: 20 in `ui-qt/SettingsDialog.qml`, 5 in
`ui-qt/SettingsField.qml`) is unapplied and was **not built or run** — cmake, cargo, `ferrous_qt.exe`
and git were out of bounds for this lane. The only check run: Qt 6.8.3 `qmlformat` parses both
post-patch files (exit 0, no diagnostics), and every `Theme.*` name the patch reads exists in
`ui-qt/Theme.qml`. A build plus the `--verify` suite are the gate.

Sources: `docs/mockups/ui-controls-settings.html` (§2 Settings), `docs/mockups/README.md` (palette,
9 px floor, radius scale, focus/disabled, no-zebra), `docs/mockups/ui-kit.html` (chips, table, staged
diff), `ui-qt/Theme.qml` (incl. the kit aliases `line`, `good`, `bad`, `panel`, `radiusMd`,
`radiusLg`).

Apply from the repo root: `git apply docs/wip/w4/settings.diff`. The hunk lines are CRLF (the files
are CRLF); a tool that strips CR from context lines will not match.

---

## What the patch does, by hunk

`ui-qt/SettingsDialog.qml`

| # | Hunk | Change |
|---|---|---|
| 1 | `-13` header | comment naming the mockup, and why the staged-diff rail is absent |
| 2 | `-63` geometry | `760 x 620` → `820 x 640` (168 rail + card pane + 56 footer; still clamped to parent − 48 by `FerrousDialog`) |
| 3 | `-358` `footerLead` | staged line: `● N errors` / `● Unsaved changes` from `errorCount` + `dirty`, replacing the bare error count |
| 4 | `-386` error chips | hover underline (the "this row navigates" cue); the pointer was already there |
| 5 | `-442` `footerTextWarn` | an encoder-restart notice is amber (a decision), like the mockup's `RESTARTS OUTPUT` |
| 6 | `-514` rail block | rail 148 → 168; the comment now describes the new selection rule |
| 7 | `-526` rail column | `spacing: 0` → `space1` (30 px rows + 2 px rhythm) |
| 8 | `-535` schema tabs | inset 4 px, 36 → 30 tall |
| 9 | `-561` schema tabs | `radiusMd`; selected = `Theme.surface` + 2 px accent bar (was an 8 % accent wash at `radiusXs`); focus ring `Theme.accent` (was `Theme.text`) |
| 10 | `-587` remote tab | same sizing as 8 |
| 11 | `-611` remote tab | same fill/ring as 9 |
| 12 | `-632` rail footer | one-line muted note → a `radiusMd` status card: `● Live document` / `● Schema defaults` in `good`/`warn`, plus one line saying what that means for an edit |
| 13 | `-709` search results | 44 → 40, no zebra, hover wash + hairline, inset to the 12 px card gutter |
| 14 | `-723` search results | margins 14 → `space4` (12) |
| 15 | `-744` search results | label 11 → 12 px |
| 16 | `-831` section header | "Scene transitions" (Video) → 30 px mono-10 eyebrow at `space6`, aligned with its content |
| 17 | `-1297` group cards | the big one: each schema group becomes a `radiusMd` card (1 px `line`, `panel` fill) with a 30 px mono-10 eyebrow header and a rule; rows are inset 12 px; the last row's trailing rule is dropped so the card border closes it; the header dims while an apply is in flight |
| 18 | `-1369` section header | "Classic app" (Advanced) → same eyebrow |
| 19 | `-1421` section header | "Presets" (Advanced) → same eyebrow |
| 20 | `-1658` hotkey rows | no zebra; 1 px `lineSoft` per row instead |

`ui-qt/SettingsField.qml`

| # | Hunk | Change |
|---|---|---|
| 21 | `-20` properties | **new** `property bool showDivider: true` (presentation only, see below) |
| 22 | `-338` row label | `Theme.muted` → `Theme.text` (the label is the row's title; help stays `faint`) |
| 23 | `-351` RESTART chip | `accentSoft` + `text` → the kit's warn chip: amber label on a 12 % amber tint computed from `Theme.warn` |
| 24 | `-611` RESTART chip | same change in the wide (list/object) branch |
| 25 | `-741` trailing rule | `visible: root.showDivider` |

Design notes worth reviewing:

- **Radius scale.** Rail rows and group cards are `radiusMd` (8 in Graphite), badge chips stay
  `radiusBadge`, the dialog frame stays `FerrousDialog`'s `radiusPanel`. No new corner value.
- **No new colours.** Everything is a token except the RESTART chip's 12 % amber tint
  (`Qt.rgba(Theme.warn.r, …, 0.12)`), because `Theme` has no `warnSoft`.
- **Integer sizes only.** 30 / 40 / 48 / 52 / 168 / 820 / 640 for boxes, 9–13 for text.
- **No horizontal scrollbar risk.** Cards are `contentWidth - 24`, rows `cardWidth - 24`; the search
  results use the same gutter.
- **Zebra removed** in both list-like surfaces (kit: "no zebra · hover row"), replaced by a hairline.

---

## Public surface preserved

`SettingsDialog.qml` — every property, signal, function and `id` is unchanged (verified by diffing
the declaration sets before/after: **0 removed**). Only new internal ids were added
(`groupCard`, `groupCardColumn`, `railDocumentColumn`, `errorPathArea`).

Properties: `activeTabId`, `advancedOpen`, `highlightPath`, `pendingScrollPath`, `presetName`,
`lastActionText`, `collectionTransition`; read-only `activeTab`, `hotkeysTab`, `remoteTab`,
`activeTabFieldCount`, `activeAdvancedCount`, `searching`.

Signal: `migrateRequested()`.

Functions: `refreshCollectionTransition()`, `setCollectionTransitionForVerify(value)`,
`openDialog()`, `closeDialog()`, `focusRailButton(index)`, `railButtonCount()`,
`focusContentScroll()`, `contentScrollY()`, `contentScrollFits()`, `tabForId(id)`,
`fieldCountForTab(tab)`, `remoteGroupFieldCount(tab)`, `advancedCountForTab(tab)`,
`visibleFieldsForGroup(group)`, `selectTab(id)`, `jumpToField(field)`, `jumpToPath(path)`,
`allFieldRows()`, `scrollToPath(path)`, `urlToPath(url)`, `presetNameAt(index)`,
`remoteSectionReport()`, `applyPresetToName()`.

Ids the `--verify` cases reach into are all intact: `railRepeater`, `remoteRailButton`,
`contentScroll`, `contentColumn`, `searchField`, `presetCombo`, `presetNameField`,
`remoteEnableBox`, `remoteNetworkBox`, `remotePortField`, `remotePasswordField`, `remoteNotice`,
`remoteSection`, `collectionTransitionEditor`, `noteColumn`, `saveAsPopup`, `importDialog`,
`exportDialog`, `scrollTimer`. Behaviour of each is untouched — the patch adds bindings and
containers, it does not move logic.

`SettingsField.qml` — all existing public properties are preserved (`field`, `record`, `owner`,
`path`, `depth`, `highlighted`, `isSettingsField`, `loading`, `localError`, and the read-only
derived ones), all functions and ids too. One **new** property:

| | |
|---|---|
| `bool showDivider` (default `true`) | the row's closing hairline. The group card passes `false` for its last row so the card border is the only bottom edge. Default `true` means `SettingsListField.qml` and `HotkeyListField.qml` render exactly as before — they do not set it. |

`SettingsField`'s `highlighted` wash, the `KEY` badge, the help/error/warning lines, and the
wide-kind (list/object) branch are unchanged apart from the chip colour.

---

## Schema bindings (unchanged)

The dialog is still generated from `ferrous.config.schema/1` through `configBridge`; **no label,
range, default, option, unit, help text or visibility rule is written in QML**, and the patch adds
none.

Read: `configBridge.tabs[].id/label/groups[].id/label/fields[]`, each field carrying `path`,
`label`, `kind`, `help`, `min`, `max`, `step`, `unit`, `options[].value/name`, `default`, `secret`,
`advanced`, `affects === "restart"` and `visible_when[].equals_any`. Also read: `document`,
`documentLive`, `dirty`, `revision`, `errors`, `errorCount`, `warnings`, `warningCount`, `valid`,
`restartNotice`, `busy`, `applyState`, `applyText`, `canApply`, `sourceText`, `searchQuery`,
`filteredFields`, `presets`, `presetCount`, `presetStatus`, `presetBusy`, `abiVersion`, `tabCount`,
`fieldCount`.

Tab ids this file names literally (everything else comes from the schema): `"general"` (open
default), `"video"` (the scene-transition card), `"advanced"` (classic app + presets), `"hotkeys"`
(registration panel), `"remote"` (the live server card, not a schema tab). Special cases kept:
`settings.hotkeys` still loads `HotkeyListField.qml`, and the schema `remote` group is still excluded
from `visibleFieldsForGroup()` so its rows render in the Remote card only.

Writes: `configBridge.setValue(path, value)` from each row, `apply()` (whole document),
`revert()`, `resetDefaults()`, `refreshDocument(force)`, the six preset calls, and
`engineBridge.setCollectionJson` for the transition. The staging model is unchanged: edits mutate the
local document, only Apply sends it, a preset load only marks the dialog dirty.

---

## Left out, because the dialog has no data for it

1. **The staged-changes rail — `old → new` rows with a per-row ✕ revert** (mockup `.side` / `.diff`,
   kit "Staged diff"). This is the one visual the mockup is built around and the patch does not draw.
   `ConfigBridge` exposes `dirty` (a bool), a **whole-document** `revert()`, `errors` (path +
   message) and `restartNotice`. It never exposes the baseline document, a changed-field list or a
   per-path revert. Drawing `CQ 18 → CQ 20` would mean snapshotting `document` in QML, which then
   reports phantom changes after a successful Apply, cannot describe nested `destinations[0]` edits
   honestly, and would have to hide the values of every `secret` field. The footer says the stage
   instead (`● N errors` / `● Unsaved changes`, the restart note, Apply/Revert), and the error chips
   keep the one per-row action that does exist — jump to the row. The honest fix is a bridge getter
   (`baseDocument()` or `changes()` plus `revertPath()`), not a QML snapshot.
2. **Rail icons and the SETUP / OUTPUT / SYSTEM group headings.** A schema tab carries `id` and
   `label` only — no pictogram and no category. A glyph table hardcoded in QML would drift the first
   time the schema gains a tab.
3. **Scope chips on card headers** (`SHARED`, `REC`, `STREAM`, `REPLAY`) and `RESTARTS OUTPUT`. The
   schema marks a *field* with `affects: "restart"` (now an amber `RESTART` chip), it has no
   per-group output scope.
4. **The header profile chip** (`Profile · 1080p60`) and the `Ctrl+K` key hint in the search field.
   There is no profile-name property, and no shortcut is bound to the search field; adding one would
   be a new keybinding, not a style.
5. **A tally key for "Replay buffer".** That row is a schema `bool`; the Settings window has no
   output/session state, so a tally would be a switch dressed up as one.

## Deliberately not touched

- The widget per `kind` (bool, int/float, text, path, enum, multiselect, size, colour, list, object),
  `SettingsDragSpin.qml`, `SettingsListField.qml`, `HotkeyListField.qml`.
- The Remote card's server logic and wording, the masked password path (still never pre-filled,
  still never logged), the password/network warnings.
- Search, presets, import/export, migration, the scene-transition card, the footer action set
  (Restore defaults · Revert · Apply), the `onAccepted` apply.
- `FerrousDialog.qml` (header/footer, scrim, shadow), `Ferrous*.qml` controls, `Theme.qml`.
- Any C++/ABI: no new `Q_PROPERTY`, signal or `Q_INVOKABLE`; `configbridge.h/.cpp` untouched. No new
  QML imports (all four already present).

## Known cosmetic edge (flag in review)

- `showDivider` is index-based. If a group's **last** field is hidden by `visible_when`, the last
  *rendered* row still draws its hairline 4 px above the card's bottom border. Fixing it needs the
  render-time visible set, which only each `SettingsField` knows; the alternative is a divider on
  every row (the pre-existing look).
- `Theme.panel` is declared twice in `Theme.qml` (line 286 as `active.panel`, line 389 as the kit
  alias for `panelFill`, same value). The patch uses the alias like the rest of the shell already
  does; the duplicate declaration is pre-existing and out of this lane.
