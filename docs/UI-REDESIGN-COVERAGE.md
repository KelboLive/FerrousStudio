# UI redesign — coverage map

**Purpose:** the redesign is only finished when every surface has been through it. This file is the checklist: what
exists, what has been designed, what inherits the system without needing its own mockup, and what is genuinely
out of reach because it belongs to the OS or to a third-party widget set.

Written against `ui-qt/` at 61 QML files / ~22 000 lines.

## 1 · Status legend

| Mark | Meaning |
|---|---|
| **SYS** | Inherits the design system — no per-surface mockup needed, but it must be re-checked in screenshots |
| **PASS** | Mocked or designed, needs an implementation pass |
| **NONE** | Not designed at all yet |
| **OUT** | Cannot be restyled here (OS dialog, third-party widget, native child window) |

## 2 · Docks (17 + preview)

Every dock gets the same frame: 30 px header, 9.5 px tracked kicker, `⋯` overflow, body padding 4–10 px depending on
row density. The tab strip and splitter handles are KDDW's, restyled through its QML module — that is one change for
all 17.

| Dock | File | Status | Notes |
|---|---|---|---|
| Scenes | `ScenesPanel.qml` 334 | **PASS** | tiles + transition card mocked (v4). Row view still exists for long lists? decide |
| Sources | `SourcesPanel.qml` 633 | **PASS** | tree mockup exists; needs drag ghost + drop states |
| Properties | `PropertiesPanel.qml` 485 | **PASS** | **dock removed**: Properties is a dialog from the source menu or a double-click (OBS behaviour); the freed column goes to the preview. Field states still need the 100 % pass |
| Preview | `PreviewPanel.qml` 346 | **PASS** | PGM/PVW mocked; needs the fallback path styled the same |
| Controls | `ControlsPanel.qml` 360 | **PASS** | mocked this pass: idle + live |
| Mixer | `MixerPanel.qml` 685 | **PASS** | rows, ballistics, blended zones mocked |
| Stats | `StatsPanel.qml` 497 | **PASS** | instrument cluster mocked |
| Performance | `PerformancePanel.qml` 532 | **PASS** | frame-time bars against a 16.7 ms deadline, p95 hairline, stage split with p95 ticks, counter strip, budget-gate table with provenance |
| Ferrous Link | `LinkPanel.qml` 495 | **PASS** | sender and receiver tables, per-mille loss, health rule printed in the footer, zero-sample row says “no data” |
| Browser | `BrowserPanel.qml` 173 | **OUT (chrome)** | WebView2 is a native child; only the frame is ours |
| Soundboard | `SoundboardPanel.qml` 636, `SoundboardPad.qml` 278 | **PASS** | 8 pads × 3 states, trim + retrigger editor, its own mixer strip, blended meter scale |
| TikTok LIVE | `TikTokDock.qml` 509 | **PASS** | three states mocked: signed out, ready, on air; six metrics replace a generic viewer count |
| TikTok chat | `TikTokChatDock.qml` 326 | **PASS** | event stream by kind, gem pills, 13 px text at 14.5:1, moderation on the row |
| VST3 | `Vst3Panel.qml` 464 | **OUT (editor)** | plugin editor is third-party; frame + parameter list are ours |
| Filters | `FiltersPanel.qml` 622, `FilterParamRow.qml` 380 | **PASS** | **dock removed**: Filters is a dialog from the source menu (OBS behaviour), with the ordered chain, enable keys, one expanded block, A/B preview, picker and frame cost. The column goes to the preview |
| Multiview | `MultiviewPanel.qml` 870 | **PASS** | 3×2 preview with PGM/PVW and safe areas, numbered tile list, projector card that states the renderer is absent |
| Vertical | `VerticalPanel.qml` 796 | **PASS** | 9:16 canvas with 8 handles, named trim bands and an overlap warning, platform targets, schematic labelled twice |

## 3 · Dialogs and popups

All seven dialogs already share `FerrousDialog` (opaque surface, 52 px header/footer, Escape/Return). What is missing is
the *content* language inside them.

| Surface | File | Status | Notes |
|---|---|---|---|
| Settings | `SettingsDialog.qml` 1624, `SettingsField.qml` 686, `SettingsDragSpin.qml` 208, `SettingsListField.qml` 196 | **PASS** | mocked: rail + cards + staged diff |
| First run | `FirstRunDialog.qml` 776 | **PASS** | migration consent with the real `importState` sequence, counts per category, an explicit “if you skip”, and the engine-failed state with the bridge's own wording |
| Setup / auto-tune | `SetupDialog.qml` 736 | **PASS** | five real phases, candidate progress (never a fake percentage), measured results table with `no data` rows, staged diff of the recommendation |
| Pre-flight | `PreflightDialog.qml` 334 | **PASS** | blocked / all-green / checking; every fail and warn names the fix and owns exactly one action |
| Diagnostics | `DiagnosticsDialog.qml` 427 | **PASS** | mono tail with severity, follow/pause, environment block, the four evidence switches as read-once keys (not toggles), empty and engine-stopped states |
| OBS import | `ObsImportDialog.qml` 689 | **PASS** | tri-state tree, three conflict answers, unsupported rows with the importer's own sentences, and a per-item report that adds up |
| Rename | `RenameDialog.qml` 91 | **SYS** | inherits; one screenshot to confirm |
| Scene transition | `SceneTransitionDialog.qml` 126, `TransitionEditor.qml` 589 | **PASS** | all eight kinds, stinger scrubber with the cut marker, missing-file state; audio is shown disabled because the engine has no stinger track |
| Add source | `AddSourceMenu.qml` 326 | **PASS** | grouped, pick-first; needs the icon set |
| Source picker | `SourcePicker.qml` 401 | **PASS** | list, sections, filter; needs empty/loading |
| Pad editor | `PadEditor.qml` 447 | **PASS** | drawn inside the soundboard page: trim handles, waveform, retrigger words, colour swatches with the chosen ring |
| OBS properties | `ObsPropertyForm.qml` 651 | **PASS** | generated tree with a revealed conditional row, modified dots, staged footer, and a host-down state with the real backoff text |

## 3b · Files and surfaces the tables above never named

Found by diffing this map against the 61 QML files. Each is a real surface with no row, so nothing has been designed for
it and nobody owns it.

| Surface | File | Status | Notes |
|---|---|---|---|
| Source editor | `SourceEditor.qml` 632, `SourceField.qml` 570 | **PASS** | the per-kind form behind Properties: Source/Transform tabs, the engine-error panel, 12 source kinds. "Properties PASS" covers the dock, not this |
| Soundboard preview | `SoundboardPreview.qml` 532 | **NONE** | what the board shows while a pad plays |
| Dialog frame | `FerrousDialog.qml` 217 | **PASS** | the 52 px header/footer every dialog inherits; never drawn |
| Glass backdrop | `GlassBackdrop.qml` 71 | **NONE** | Studio Glass is a blur, i.e. a GPU pass. Needs a measured decision, not only a look |
| Command palette | — | **PASS** | the app bar has a command *field*; there is no overlay (grouped results, recents, keyboard model) |
| Icon set | — | **PASS** | icons are drawn ad hoc per mockup; there is no sheet, size rule or vocabulary to implement from |
| About / update / crash | — | **NONE** | no surface in QML and none in the mockups |
| Uninstaller page | `installer/FerrousQt.iss` | **NONE** | the owner asked for "remove old profiles/settings/temp, keep recordings"; that page is undrawn |
| Projector window | native child | **OUT (chrome)** | the dock is designed; the window is a native child (airspace) |

## 4 · Chrome

| Surface | File | Status | Notes |
|---|---|---|---|
| Toolbar | `Toolbar.qml` 439 | **PASS** | becomes the app bar: wordmark, context chips, command field, status, tally |
| Dock rail | `DockRail.qml` 149 | **PASS** | icon + label, active bar |
| Status bar | `StatusBar.qml` 165 | **PASS** | healthy / warning / starting, warnings click through to the owning dock, last action fades |
| Window frame | native | **OUT** | native title bar; we do not draw one |
| Toast | `Main.qml` (`toastText`) | **PASS** | success, warning, UNDO, 3-stack above the mixer; errors are banners, never toasts |
| Tab strip / splitters | KDDW QML | **PASS** | restyle once for all docks |

## 5 · Components that must be finished first

| Component | File | Status |
|---|---|---|
| Buttons, fields, combos, checks, sliders, segmented | `Ferrous*.qml` (7 files) | SYS — but need the new palette + icon set |
| Meter, fader, channel row | `ChannelStrip.qml` 395 | **PASS** — mocked; the row variant does not exist yet |
| Empty state | `FerrousEmptyState.qml` 115 | SYS — needs icon + action variants |
| Hotkey capture field | `HotkeyListField.qml` 717 | **NONE** — the "press a chord" state is a nook worth designing |
| Filter param row | `FilterParamRow.qml` 380, `ParamRow.qml` 54 | **NONE** |
| Transform row | `TransformRow.qml` 122 | **PASS** — slider + numeric + linked scale |
| Source/scene rows | `SourceRow.qml` 295, `SceneRow.qml` 179 | **PASS** — tree states mocked |

## 6 · The nooks — the parts everyone forgets

These do not need their own mockup each; they need one decision and one place to look it up. They are collected in
`docs/mockups/ui-kit.html`.

1. **Scrollbar.** 10 px track, 6 px thumb, brighter on hover, disappears when not scrollable.
2. **Tooltip.** 28 px, 11 px text, 400 ms delay, never over the pointer, wraps at 260 px.
3. **Context menu.** 32 px rows, 14 px icons, shortcut column right-aligned, separators as 1 px + 6 px spacing.
4. **Dropdown popup.** Same surface as context menu, max 8 rows then scroll, search field when > 12.
5. **Tabs (dock strip).** 28 px, active tab gets the accent underline and panel background; close button on hover.
6. **Splitter.** 1 px line, 8 px hit area, accent on drag.
7. **Focus ring.** 2 px accent, 2 px offset, never clipped by the parent.
8. **Drag ghost + drop indicator.** 90 % opacity row, 2 px accent insertion line, group rows get a ring.
9. **Toast.** Bottom centre, 28 px, icon + text + optional undo, 4 s, stacks max 3.
10. **Status bar.** fps · encoder · bitrate · warnings, mono, 10.5 px.
10b. **Tally key, not a switch.** An *output* (record, replay, virtual camera) is armed with a 34 × 30 key that
    fills with its own colour — red record, accent replay, cyan camera — and shows a bar under the glyph. A
    **switch is only allowed for an immediate preference** (a Settings toggle); if the control starts or stops a
    session, it is a key or a button. Decided 2026-12-04; the three-state comparison is in
    `docs/mockups/ui-switches.html`.
11. **Loading.** Skeleton rows for lists, spinner only for actions that block, never a blank dock.
12. **Empty state.** Icon 24, title 12.5, one sentence 11, one action button.
13. **Error banner.** Inline, not a dialog: 1 px red border, message, Retry, dismiss.
14. **Badges / chips.** 10 px mono, 999 radius, semantic colour only (live red, info cyan, warn amber).
15. **Table.** 22 px rows, sticky header 26 px, mono right-aligned numbers, zebra off, hover on.
16. **Number field with unit.** Value editable, unit as suffix, range in the tooltip, arrow keys step.
17. **Colour field.** Swatch 22 × 22, hex on the right, alpha as a second swatch.
18. **File field.** Path elided from the left, Browse button, drop target.
19. **Progress.** Determinate bar 4 px, indeterminate as a moving segment, never a fake percentage.
20. **Keyboard hint.** `Ctrl+K` style: 10 px mono, 1 px border, 3 px radius.

## 7 · States matrix — every surface, four states

For each dock and dialog: **normal · empty · loading · error**. A surface is not designed until all four exist. The
system rule: empty = icon + sentence + action; loading = skeleton in the same layout; error = inline banner with the
engine's own text and a Retry where retrying is meaningful.

## 8 · Out of scope, and why

- **Native title bar, file pickers, message boxes, tray menu** — OS-drawn. We can only influence the app icon and the
  window title.
- **WebView2 content, VST3 plugin editors** — third-party child windows; they composite above QML (airspace), so we
  style their frame and nothing inside.
- **KDDW limitations** — no tab reordering, no side bars (crashes), approximate split shares. The redesign works
  inside those; it does not fix them.

## 9 · Suggested waves

| Wave | Contents | Why this order |
|---|---|---|
| 1 | Palette + icon set + kit components (scrollbar, tooltip, menu, tab, toast, empty, banner) | every surface inherits; do it once |
| 2 | Chrome: app bar, dock rail, status bar, dock headers, tab strip | visible everywhere immediately |
| 3 | The five surfaces a session touches: Scenes, Sources, Properties, Preview, Controls, Mixer | the redesign people actually feel |
| 4 | Settings, First run, Pre-flight, Diagnostics | setup and recovery |
| 5 | OBS property form, transitions, and the First run / Setup / Pre-flight / Diagnostics / OBS import dialogs | long tail, all inherit wave 1 |

Waves 1–3 are the beta-visible set. Waves 4–5 can land after a beta if the scope has to shrink.
