# UI redesign — coverage map

**Purpose:** the redesign is only finished when every surface has been through it. This file is the checklist: what
exists, what has been designed, what inherits the system without needing its own mockup, and what is genuinely
out of reach because it belongs to the OS or to a third-party widget set.

Written against `ui-qt/` at 69 QML files / ~41 800 lines (2026-12-05).

## 1 · Status legend

| Mark | Meaning |
|---|---|
| **DONE** | Integrated into the shell and captured from the built `ferrous_qt.exe`; the capture is named in the row. Keep it that way |
| **SYS** | Inherits the design system — no per-surface mockup needed, but it must be re-checked in screenshots |
| **PASS** | Mocked or designed, needs an implementation pass |
| **NONE** | Not designed at all yet |
| **OUT** | Cannot be restyled here (OS dialog, third-party widget, native child window) |

## 2 · Docks (17 + preview)

Every dock gets the same frame: one 30 px header with a tracked uppercase kicker, the dock's own
actions beside it (registered through `DockActions.qml` — `register` / `registerLead` /
`registerKicker`), a 1 px rule underneath, and named Float/Close title keys (`FerrousTitleBar.qml`
loaded through `FerrousViewFactory`). No dock draws a second rail row. When a dock is too narrow,
or Windows text size is raised (125–225 %), the row degrades instead of overlapping its
neighbours: the kicker elides, then the lead actions drop, then the right actions; the Float/Close
keys stay. The tab strip is the shell's own `FerrousTabBar.qml`; only the splitter handles are
still KDDW's. The old `⋯` overflow menu is retired everywhere.

| Dock | File | Status | Notes |
|---|---|---|---|
| Scenes | `ScenesPanel.qml`, `SceneRow.qml` | **DONE** | mockup tiles (gradient thumb, live dot, 1 px accent ring), header `+`/lens, transition card with **Configure** + present-but-disabled **Transition** (D1); keyboard reorder, lock, merged arrow navigation, inline refusals. `21-scenes-populated.png`, `parity-full-normal.png` |
| Sources | `SourcesPanel.qml`, `SourceRow.qml` | **DONE** | 26 px rows, 15 px tree indent, mockup ink/meta/eye/lock; header `+`, new-group, `⋯` (rename/group/ungroup/remove); group/ungroup tree, visibility/lock, double-click Properties. `22-source-selected.png`, `parity-full-normal.png` |
| Properties | `PropertiesPanel.qml` 485 (closed), `SourcePropertiesDialog.qml` 357 | **DONE** | the dock is replaced by a dialog from the row menu or a double-click (OBS behaviour); the dock stays registered and closed so saved layouts and verify keep it. `dialog-properties-graphite.png`, `303-source-editor-graphite-2.png` |
| Preview | `PreviewPanel.qml` | **DONE** | one-row header (frame switch leads, H\|V + 1080p chip), 9 px inset, bare PGM tag + centred 18 px scene name, 72 px PVW wedge (amber edge, warn tag, `Fade →` disabled per D2), FerrousChip prevbar; zero-readback vertical ring, safe area + grid, fallback border. `18b-preview-floating-desktop.png`, `vertical-preview-live.png`, `parity-full-normal.png` |
| Controls | `ControlsPanel.qml` 1143 | **DONE** | session block, three tally rows + the vertical key, live sub-lines and blocked reasons. `53-controls-panel.png`, `mig-07-controls-graphite.png` |
| Mixer | `MixerPanel.qml`, `ChannelStrip.qml` | **DONE** | mockup band: header chips (LUFS / 48 kHz / clip / Reset), 1 px gutters, 34 px rows with track chips and a UI-only selected row, 7/9 px zone meters, 3 px rail + unity tick + knob, 22 px channel M/MON keys plus the master **M** (real `ferrous_audio_set_master_mute`), `#0d1019` master with INT/TP/LRA boxes; no LIMITER (D3). `54-mixer-panel.png`, `56-mixer-glass.png`, `parity-full-normal.png` |
| Stats | `StatsPanel.qml` | **DONE** | at the approved 186 px column: spark + ENCODE/COMPOSE/DROPPED/VRAM + GPU/CPU bars (mockup preset, real rows, ENCODE `—` without a counter); wide layout keeps the full instrument list, choose-stats popup and outputs table. `69-stats-graphite-2.png`, `70-stats-choose-stats-2.png`, `parity-full-normal.png` |
| Performance | `PerformancePanel.qml` 957 | **DONE** | 120-sample frame bars against 16.7 ms, p95 hairline, real passes/frame counters (no invented ms), utilisation graphs. `71-performance-graphite-2.png` |
| Ferrous Link | `LinkPanel.qml` 748 | **DONE** | sender and receiver tables at ≥700 px, wrapped metric grid below; per-mille loss/late, decode p50/p95, reset, health rule in the footer. `271-link-graphite-2.png` |
| Browser | `BrowserPanel.qml` 173 | **OUT (chrome)** | WebView2 is a native child; only the frame is ours |
| Soundboard | `SoundboardPanel.qml` 787, `SoundboardPad.qml` 385, `PadEditor.qml` 538 | **DONE** | pads × 3 states, roving focus, trim/retrigger editor, its own mixer strip. `35-soundboard-dock.png`, `37-soundboard-editor.png` |
| TikTok LIVE | `TikTokDock.qml` 849 | **DONE** | three states: signed out, ready, on air; six metrics replace a generic viewer count. `40-tiktok-dock.png` |
| TikTok chat | `TikTokChatDock.qml` 662 | **DONE** | event stream by kind, gem pills, 13 px text at 14.5:1, moderation on the row. `41-tiktok-chat-dock.png` |
| VST3 | `Vst3Panel.qml` 464 | **OUT (editor)** | plugin editor is third-party; frame + parameter list are ours |
| Filters | `FiltersPanel.qml` 622 (closed), `FiltersDialog.qml` 1106 | **DONE** | dialog from the row menu (OBS behaviour): ordered chain, enable keys, one expanded block, A/B preview, picker, frame cost; the dock stays registered and closed. `dialog-filters-graphite.png`, `85-filters-graphite-2.png` |
| Multiview | `MultiviewPanel.qml` 1010 | **DONE** | 16:9 canvas with PGM/MUTED tiles, numbered tile list, projector cards that state the renderer is absent. `88-multiview-graphite-2.png` |
| Vertical | `VerticalPanel.qml` 1137 | **DONE** | live shared-texture canvas, named trim bands, 8 handles, target chips, placement rows; schematic fallback labelled. `91-vertical-graphite-2.png`, `vertical-preview-live.png` |

## 2b · Window composition (the default layout)

A surface can be restyled and still be in the wrong place. This row is the whole window, from
`docs/mockups/ui-studio-v4.html`: it is asserted by `--verify`, not judged from a screenshot.

| Surface | File | Status | Notes |
|---|---|---|---|
| Default composition | `Main.qml` (`buildDefaultLayout`, `fitDefaultColumns`) | **DONE** | Scenes 176 \| Sources 226 \| Preview flex \| Stats 186, audio band full width at 182 px (2 channel columns + a 248 px master), Controls a closed tab in the Stats group, Stats the visible tab. `--verify` case 23 asserts all four sizes, that Controls is closed and Stats is open, and captures `13-docked-default.png`. Envelope schema v14: v11 (pre-mockup geometry), v12 (the first v4 default) and v13 (written through LayoutSaver's relative round trip, which collapsed Scenes to 80 px before the re-fit existed) are refused once each, so a stale envelope cannot hide the approved layout. Reset to default rebuilds it and re-runs the fit. |

## 3 · Dialogs and popups

All seven dialogs already share `FerrousDialog` (opaque surface, 52 px header/footer, Escape/Return). What is missing is
the *content* language inside them.

| Surface | File | Status | Notes |
|---|---|---|---|
| Settings | `SettingsDialog.qml` 1740, `SettingsField.qml` 740, `SettingsDragSpin.qml` 208, `SettingsListField.qml` 196 | **DONE** | rail + cards, search jump, staged document with Apply/Revert, encoder + preset resolvers intact. `61-settings-graphite.png`, `261-settings-video-graphite.png` |
| First run | `FirstRunDialog.qml` 1276 | **DONE** | five-step strip from `importState`, consent cards, the “if you skip” card, engine-failed state with the bridge's wording. `97-migration-graphite.png` |
| Setup / auto-tune | `SetupDialog.qml` 968 | **DONE** | five real phases, determinate/indeterminate progress, measured results table with `no data`, one Apply. `57-setup-autotune-graphite.png` |
| Pre-flight | `PreflightDialog.qml` 365 | **DONE** | blocked / all-green / checking; every fail and warn names the fix and owns one action. `79-preflight-graphite.png` |
| Diagnostics | `DiagnosticsDialog.qml` 510 | **DONE** | consent bundle: contents table, hidden values, warnings, notes, save/reveal. `82-diagnostics-graphite.png` |
| OBS import | `ObsImportDialog.qml` 740 | **DONE** | detection strip, summary card, per-item mapping rows, skipped/warnings, import. `76-obs-import-graphite.png` |
| Rename | `RenameDialog.qml` 91 | **SYS** | inherits the dialog frame; captured in `23-rename-dialog.png` |
| Scene transition | `SceneTransitionDialog.qml` 146, `TransitionEditor.qml` 1192 | **DONE** | all eight kinds, collection default, stinger scrubber with the cut marker, missing-file state. `264-scene-transition-graphite.png` |
| Add source | `AddSourceMenu.qml` 326 | **DONE** | grouped kinds, pick-first, search. `300-add-source-graphite.png` |
| Source picker | `SourcePicker.qml` 401 | **DONE** | display and window pickers, sections, filters. `309-display-picker-graphite.png`, `312-window-picker-graphite.png` |
| Pad editor | `PadEditor.qml` 538 | **DONE** | trim handles, waveform, retrigger words, colour swatches. `37-soundboard-editor.png` |
| OBS properties | `ObsPropertyForm.qml` 651 | **DONE** | generated tree, conditional rows, modified dots, staged footer, host-down state. `obs-07-property-form-graphite-2.png` |

## 3b · Files and surfaces the tables above never named

Found by diffing this map against the 69 QML files. Each is a real surface; the ones still **NONE** have no design
and nobody owns them.

| Surface | File | Status | Notes |
|---|---|---|---|
| Source editor | `SourceEditor.qml` 640, `SourceField.qml` 605 | **DONE** | the per-kind form behind the Properties dialog: Source/Transform tabs, engine-error panel, 12 source kinds. `303-source-editor-graphite-2.png`, `dialog-properties-graphite.png` |
| Soundboard preview | `SoundboardPreview.qml` 582 | **NONE** | a standalone harness (its header documents `qml` invocation); the dock does not embed it, so it is not a shipped surface |
| Dialog frame | `FerrousDialog.qml` 219 | **DONE** | the 52 px header/footer every dialog inherits; `dialog-filters-graphite.png`, `79-preflight-graphite.png` |
| Glass backdrop | `GlassBackdrop.qml` 58 | **NONE** | Studio Glass is a blur, i.e. a GPU pass. Needs a measured decision, not only a look |
| Command palette | `CommandPalette.qml` 432 | **PASS** | the overlay exists (Ctrl+K, grouped results, keyboard model); no dedicated capture yet |
| Icon set | `ui-qt/Icon.qml`, `ui-qt/icons/*.svg`, `docs/archive/wip/ui-tail/ICON-SET.md` | **DONE** | the 47-glyph sheet is live: `Icon.qml` sits at the module root and resolves per-colour files generated at configure time (`icons/generate-tinted.ps1` over `FERROUS_ICON_COLORS`); `FerrousButton`/`DockHeaderKey.iconName` and `FerrousEmptyState` are the call sites, and the MDL2 sweep covers chrome, docks, scenes/sources, preview/stats, mixer/controls and dialogs. `polish-normal.png`, `icons-normal.png` |
| About / update / crash | `AboutDialog.qml` | **DONE** | one place that states the build: name, version (`Qt.application.version`, the workspace Cargo version), renderer/ABI from the live bridge, GPL-3.0 + Qt LGPL notices, log path, update state ("no update call" is stated, not invented). `--open-dialog about`; `about-graphite.png` |
| Uninstaller page | `installer/FerrousQt.iss` | **NONE** | the data dialog is implemented and audited (`docs/QT-PACKAGING.md`); it needs a real uninstall run to capture, so no screenshot exists |
| Projector window | native child | **OUT (chrome)** | the dock is designed; the window is a native child (airspace) |

## 4 · Chrome

| Surface | File | Status | Notes |
|---|---|---|---|
| Toolbar | `Toolbar.qml` 511 | **DONE** | the app bar: wordmark, context chips, command field, status, tally. In every capture, e.g. `61-settings-graphite.png` |
| Dock rail | `DockActions.qml` + `FerrousTitleBar.qml` | **DONE** | `DockRail.qml` is retired; the folded 30 px title bar carries the kicker, lead/right actions and the Float/Close keys, so each dock draws one header row. `parity-full-normal.png` |
| Status bar | `StatusBar.qml` 242 | **DONE** | healthy / warning / starting, warnings click through, last action. `279-classic-layout-status-graphite.png` |
| Window frame | native | **OUT** | native title bar, forced dark with `DwmSetWindowAttribute` immersive dark mode (attr 20, fallback 19); we do not draw one. `parity-dock-chrome-normal.png` |
| Toast | `Main.qml` (`toastText`) | **DONE** | success, warning, UNDO, 3-stack above the mixer; errors are banners, never toasts. `21-scenes-populated.png` |
| Tab strip / splitters | `FerrousTabBar.qml`, `FerrousTitleBar.qml` via `FerrousViewFactory` | **DONE** | the shell owns the 28 px tab strip and the 30 px title bar for every dock (KDDW's own load as fallback with a warning); only splitter handles stay KDDW's. Visible in every dock capture, e.g. `parity-dock-chrome-normal.png` |
| View menu | `ViewMenu.qml` | **DONE** | a `Popup`, not a Qt `Menu`: eight rows, inline disclosures for Panels/Layout/Session, actions close, the `⋯` key toggles, and no native submenu popup to flash white. `33c-view-menu.png` |

## 5 · Components that must be finished first

| Component | File | Status |
|---|---|---|
| Buttons, fields, combos, checks, sliders, segmented | `Ferrous*.qml` (7 files) | SYS — restyled from the tokens; checked across the captures above |
| Meter, fader, channel row | `ChannelStrip.qml` 761 | **PASS** — the mixer rows are shipped; the standalone channel-row variant does not exist |
| Empty state | `FerrousEmptyState.qml` 115 | SYS — needs icon + action variants |
| Hotkey capture field | `HotkeyListField.qml` 717 | **PASS** — the "press a chord" state exists (live key capture, conflict and invalid states) inside Settings → Hotkeys; `94-settings-hotkeys.png` shows the list, the capture-in-progress state still needs its own shot |
| Filter param row | `FiltersDialog.qml` 1106 | **DONE** — the dialog draws its own draggable chain rows and parameter blocks (`dialog-filters-graphite.png`); `FilterParamRow.qml` remains for the closed dock |
| Transform row | `TransformRow.qml` 122 | **DONE** — slider + numeric + linked scale in the source editor (`303-source-editor-graphite-2.png`) |
| Source/scene rows | `SourceRow.qml` 401, `SceneRow.qml` 476 | **DONE** — tree/tile states, lock, visibility, rename. `22-source-selected.png`, `21-scenes-populated.png` |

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

The per-surface audit is `docs/archive/wip/ui-tail/STATES-MATRIX.md` (27 surfaces, verdicts taken from the QML and the
captures, not from intent). Two shared pieces close most of the gap: `FerrousBanner.qml` is the one inline error
(active condition, tone, title, the bridge's own body, one action, optional dismiss, `AlertMessage` role), and
`FerrousEmptyState` now carries `busy`, so a slow boot reads as *starting* / *applying* instead of the false
*engine is not running*. Scenes, Sources and Preview use it; the standalone panels that used ad-hoc warn lines
(Controls, Mixer, Multiview, VST3) use the banner.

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

## 10 · Status log

- **2026-12-05 — waves 1–3 integrated and captured.** Every dock and dialog above marked **DONE** was restyled from
  `docs/mockups/*` and captured from the built `ui-qt/build/ferrous_qt.exe` (the capture is named in its row; all live
  under `ui-qt/build/verify/`). Full evidence run: `--verify`, 673 ticks, 0 failures, 830.4 s. Wave 4 (Settings,
  transitions) landed in the same integration. Theme coverage is the same for Graphite, Studio Glass and Broadcast —
  each dock/dialog capture set carries all three.
- **2026-12-06 — the approved composition, not just the surfaces.** The default layout now *is*
  `docs/mockups/ui-studio-v4.html` (Scenes 176 | Sources 226 | Preview flex | Stats 186, audio band full width at
  182 px, Controls a closed tab in the Stats group) and `--verify` case 23 asserts it instead of trusting a
  screenshot. The four columns survived a real bug found this way: KDDW redistributes the nested splits after the
  first pass and handed back an 80 px Scenes column; the shell re-fits once the layout settles, and the envelope
  schema moved to v14 so no stale geometry can hide it. Stats grew a narrow mode with the mockup's short tracked
  labels, the mixer's master is the mockup's 248 px, and the preview footer reports the program rate (60.0 fps) rather
  than the double-present artefact (127). Also this pass: `FerrousBanner` replaces the ad-hoc error lines in Controls,
  Mixer, Multiview and VST3; Scenes/Sources/Preview gained the loading and failed phases; the stinger/matte editor
  reports a media path that does not exist instead of showing nothing; About is captured. Full `--verify` on this
  build: 655 ticks, 0 failures, 830.4 s, RESULT=PASS, with the composition asserts green
  (`[layout] settled sizes: scenes 176 sources 226 stats 186 band 182`).
- **Still open (not beta blockers, disclosed in `BETA-NOTES.md`):** command-palette capture, the glass blur decision,
  the Hotkey "press a chord" capture, and an uninstaller screenshot from a real uninstall run.
- **Out of reach:** native title bar and OS pickers, WebView2 content, VST3 editors, KDDW limits (unchanged).
