# UI refresh — measured diagnosis and token spec (`ui-qt/`)

The owner's verdict is one sentence: the shell is **"very rough"**. This document turns that into a
numbered, measurable work list so one implementer can finish it without taste debates.

- **Snapshot.** Branch `ui/modern-shell`, starting from `HEAD 517f50e` on 2026-12-04. Another agent
  moved HEAD to `85846b6` while this audit ran; `git diff 517f50e..85846b6 -- ui-qt` is empty, so every
  line reference below still lands. The `docs/README.md` index line is already committed in `8ab1cf0`.
  Read-only with respect to the product: no `ui-qt/**`, `crates/**`, `tools/**` or `installer/**` file
  was edited to produce this document.
- **Scope.** The Qt shell only. The shipping egui shell (`app/`) is the parity reference for
  *behaviour*, not for pixels.
- **Evidence.** The screenshots in `ui-qt/build/verify/` listed in §1.1, plus a re-read of every QML
  file named in the line references. The app was not rebuilt while writing this; line numbers are
  from `517f50e` and every finding quotes the code so a `grep` can re-land it.
- **Binding constraints.** Three themes stay (Graphite, Studio Glass, Broadcast). No HDR, no light
  theme, no new windows, no new dependency. `docs/GPU-BUDGET.md` applies: every fix below is QML
  geometry/colour; none adds a render pass. Motion stays ≤ 90 ms (`Theme.animMs`).
- **The one scheduling fact.** No item here is safe to implement while another agent edits
  `ui-qt`. The implementation needs the lock. See §7.

---

## 0. Verdict in numbers

| # | Systemic cause | Measurement | Screens |
|---|---|---|---|
| D1 | Type is too small and flat | 508 of 580 literal `font.pixelSize` declarations are 8–10 px (87.6 %); 7 px is used 4×; body 12 px is used 8× | all |
| D2 | Every dock has two headers | 30 px KDDW title + ~20 px in-panel eyebrow = 50 px before the first row | all docks |
| D3 | Developer strings and test controls are product UI | 18-row debug table (C15), including 1 test popup and several monospace path/state lines | toolbar, preview, panels, settings, stats |
| D4 | Two control languages | custom `FerrousButton` vs stock `CheckBox`/`ComboBox`/`TabBar`; two fader handles (10 px circle vs 20×9 rect) | settings, properties, docks |
| D5 | Spacing is ad hoc | 13 distinct `spacing:` values from 0 to 18 px; 6 px is used 77×, 5 px 34×, 3 px 27× | all |
| D6 | States are missing | disabled looks identical to enabled (`FerrousButton.qml` has no `enabled` branch); empty states are one 11 px line | toolbar, panels |
| D7 | Accent means five things | selected, primary action, visibility, LIVE, focus | especially Broadcast |
| D8 | Fixed geometry meets a smaller container | 88 px of M/S/MON inside an 84 px strip; 214 px master of a 720 px dock; 7 max-widths in a 26 px status bar | mixer, status bar, settings |

The rest of the document is the evidence, the token values, and the fix list.

---

## 1. Evidence

### 1.1 Screenshots inspected

| File | What it shows | Used for |
|---|---|---|
| `01-default-texture.png` | Default 1456×899 window, Graphite, popup over the texture, status bar overflow | toolbar, docks, properties empty, toast, status bar |
| `11-engine-loaded.png` | Engine loaded, 3 scenes, 2 sources, stats in Controls | Scenes/Sources rows, header duplication |
| `53-controls-panel.png` | Controls + Stats tabbed, Filters populated, 6 sources | tabs, Controls cards, mixer label truncation |
| `54-mixer-panel.png` | Mixer with 3 channels, master block, Performance tab | mixer proportions, stage-cost bars |
| `61-settings-graphite.png` | Settings General, Graphite | rail, section headers, form rhythm, footer |
| `107-a11y-scene-row-graphite.png` | **Verify Overlay** scene selected, keyboard focus | selected row, focus ring, Preview empty stage |
| `62-settings-glass.png`, `63-settings-broadcast.png` | same dialog in the other two themes | Glass contrast, Broadcast red overload |
| `69-stats-graphite.png`, `71-performance-graphite.png` | Stats and Performance at 720×820 | table density, column alignment, dev copy |
| `102-a11y-settings-rail-graphite.png` | 2 px focus ring on the General rail button | focus/selected interaction |
| `22-source-selected.png` | Properties populated (Engine Bars), X/Y/Scale sliders | form rhythm, slider language |
| `23-rename-dialog.png` | Rename source dialog over a live preview | dialog chrome, no scrim |
| `79-preflight-graphite.png`, `82-diagnostics-graphite.png` | Pre-flight and Save diagnostics | dialog body copy, empty areas |
| `13-docked-default.png` | Default docks before any interaction | 30 px KDDW title bar, separator gaps |

### 1.2 Not inspected (do not assume)

- **No screenshot of a genuinely empty Scenes / Sources / Properties / Mixer panel.** The empty-state
  text is quoted from code (`ScenesPanel.qml:232-242`, `SourcesPanel.qml:281-292`,
  `PropertiesPanel.qml:144-152`, `MixerPanel.qml:265-277`), not seen rendered.
- **No 125 % / 150 % capture, no mixed-DPI floating-dock capture, no NVDA session.** Those stay in
  Phase 3 with the existing items U-11/U-12 (`docs/PARITY-MATRIX.md` §7).
- **No hover/pressed/disabled capture.** `FerrousButton` disabled rendering is inferred from code: the
  `contentItem.color` and `background` bindings never read `control.enabled`.

### 1.3 External file used for the dock chrome

The dock title bar is not Ferrous QML. It is the installed KDDW 2.5.1 module:
`D:\build\kddw\com\kdab\dockwidgets\TitleBar.qml` — `SystemPalette` at `:28-31`, title colour at
`:39`, `heightWhenVisible: 30` at `:32`, and buttons from `TitleBarButton.qml:29-33`
(`height: image.implicitHeight + 5`, hover border only). Tabs are a stock `TabBar`/`TabButton`
(`TabBar.qml:94-107`) and inherit the application font (9.5 pt ≈ 13 px, `main.cpp:137-138`).
**Consequence:** the title bar cannot be restyled from our QML (`ViewFactory::titleBarFilename()` has
no setter; a custom bar needs a C++ `ViewFactory` subclass). The plan below therefore treats the 30 px
bar as neutral window chrome and removes the duplicate header *inside* the panel, which is ours.

---

## 2. Diagnosis

### 2.1 The five visible defects, in order of screen area

1. **Two titles per dock** (D2). Scenes shows "Scenes" at 13 px in the KDDW bar and "SCENES" at 10 px
   bold with 1.2 px tracking ≈30 px below (`ScenesPanel.qml:143-150`). The same happens in Sources
   (`SourcesPanel.qml:156-163`), Preview (`PreviewPanel.qml:56-63`), Controls
   (`ControlsPanel.qml:188-195`), Mixer (`MixerPanel.qml:101-108`), Properties
   (`PropertiesPanel.qml:117-124`), Stats (`StatsPanel.qml:74-81`) and Filters. In tabbed groups the
   tab already names the panel (`53-controls-panel.png`: tab "Controls", eyebrow "CONTROLS").
2. **Text is 8–10 px where the chrome is 13 px** (D1). The tab bar and menus are ~13 px because they
   use the application font; every panel label is smaller (`Theme.fontBody` is declared 12.5 and
   referenced nowhere; `A11Y-AUDIT.md` §3.2). The hierarchy is inverted: chrome outranks content.
3. **Developer state is the loudest element** (D3). The Preview's most prominent chip is
   "ENGINE SHARED TEXTURE" at 8 px bold in an 18 px accent chip (`PreviewPanel.qml:74-103`); the
   toolbar carries a full engine version string (`Toolbar.qml:484-490`) and a "Child HWND fallback"
   text button (`:492-498`); the status bar is a 13-text run-on that clips its own last item at
   1440 px (`StatusBar.qml:203-208`, visible as "Direct3D 1" in `01-default-texture.png`).
4. **No state language** (D6). Disabled buttons do not change; empty panels are a sentence; loading
   is invisible. `FerrousButton.qml:33-48` and `:52-91` have no `enabled`/`pressed` distinction
   beyond `control.down`, and no disabled text colour.
5. **Stock widgets break the language** (D4). Settings' checkboxes are square 20 px boxes with a
   1 px outline (`SettingsField.qml:356-365`), the combo boxes are stock `ComboBox`
   (`SettingsField.qml:435-467`), the Settings rail is a stack of 9 bordered 32 px buttons
   (`SettingsDialog.qml:459-495`), and Properties' slider handle is a 10 px white circle
   (`TransformRow.qml:125-136`) while the mixer fader handle is a 20×9 rounded rectangle
   (`ChannelStrip.qml:156-169`).

### 2.2 Main window and toolbar — `Toolbar.qml`, `Main.qml:764-851`

| Visible symptom | Where | Why | Fix |
|---|---|---|---|
| 13 hit targets in one 54 px row, no group separators; two 1 px rules in the whole row (after brand, before status) | `Toolbar.qml:136-140` (spacing 10), separators at `:178-184`, `:467-471` | Groups exist in the code but not on screen: "THEME", "VIEW", "LAYOUT" are 9 px labels (`:223-230`, `:297-304`, `:441-448`) that read as text buttons | C04 |
| Three unselected theme buttons each get a 1 px border, so the theme row is six vertical borders in 250 px | `Toolbar.qml:232-252`, `FerrousButton.qml:79-88` | Selected and unselected differ only by border colour + 20 % fill | C04, C02 |
| "Qt shell · connected slice" is permanent 9 px product copy under the brand | `Toolbar.qml:169-175` | Migration slice label never removed | C04 |
| "engine: GPU · v1.1.6 · 1 scene" in a 22 px chip | `Toolbar.qml:484-490` | One chip carries three facts and a version | C04 |
| "Child HWND fallback" is a 128 px text button sitting between status and Record | `Toolbar.qml:492-498` | A diagnostic toggle promoted to primary chrome | C04 |
| FPS chip elides in the middle and caps at 190 px | `Toolbar.qml:99-128` | `implicitWidth` cap, `ElideMiddle` | C04 |
| Scene chip: "SCENE" 9 px + name 11 px in a 30 px pill | `Toolbar.qml:187-216` | No control affordance (it is not clickable) | C04 |

### 2.3 Dock chrome — 30 px KDDW title + 20 px eyebrow

| Visible symptom | Where | Why | Fix |
|---|---|---|---|
| The title bar title is 13 px regular and uses `SystemPalette`, so it does not follow Graphite/Glass/Broadcast | KDDW `TitleBar.qml:31,39` (external) | Third-party, not our QML | C03 (palette + rail) |
| Close/float hit areas are `image.implicitHeight + 5` with no minimum and no resting affordance; hover adds a 1 px system border | KDDW `TitleBarButton.qml:29-33` | Hover-only, mouse-only (also `A11Y-AUDIT.md` §1.5) | C03 (⋯ menu) |
| In the tabbed Properties group, the tab bar is 34 px of 13 px text, then the panel repeats the name at 10 px | `Main.qml:231-235`, `PropertiesPanel.qml:117-124` | Two independent header systems | C03 |
| Selected tab is only a surface fill; the active panel has no accent marker | KDDW `TabBar.qml:94-107`, panel top hairline `ScenesPanel.qml:125-132` | Palette-driven tab, 5 % white hairline | C03 |
| Scenes panel: 10 px eyebrow + 9 px count + three 24 px glyph buttons in 226 px | `ScenesPanel.qml:143-186` | Four elements, no grouping | C03 |
| Sources panel: 8 px scene name in a 16 px pill + 9 px count + three 24 px buttons | `SourcesPanel.qml:156-225` | Same | C03 |

### 2.4 Scenes — `ScenesPanel.qml`, `SceneRow.qml`

| Visible symptom | Where | Why | Fix |
|---|---|---|---|
| "SCENES" + count "3" + "+ − ✎" at 24 px each, all on one line | `ScenesPanel.qml:143-186` | Eyebrow duplicates the tab | C03 |
| Row is 30 px: 6 px dot, 12 px label, 9 px mono meta; selected row is outlined on all four edges by a 1 px `accentDim` border | `SceneRow.qml:23`, `:41-50`, `:100-126` | Selection expressed as a box | C05 |
| Footer is 8 px mono collection status, then a 1 px rule, then "+ Add Scene" 22 px | `ScenesPanel.qml:245-265` | Developer status kept as a permanent footer | C05 |
| Two add affordances 34 px apart: header "+" and footer "+ Add Scene" | `ScenesPanel.qml:162-168`, `:260-265` | Both call `addSceneNow()` | C05 |
| Empty state: "No scenes" / "Engine not running" at 11 px, centred, no action | `ScenesPanel.qml:232-242` | No empty-state component | C07 |

### 2.5 Sources — `SourcesPanel.qml`, `SourceRow.qml`

| Visible symptom | Where | Why | Fix |
|---|---|---|---|
| Active scene pill is 8 px text inside a 16 px chip | `SourcesPanel.qml:165-183` | Chip is smaller than its own text ramp | C03 |
| Row is 28 px, one line: eye glyph 13 px, grip 10 px, name 11 px, kind 8 px mono, max width 86 | `SourceRow.qml:23`, `:59-149` | Five zones in 226 px | C05 |
| Kind repeats the name for test patterns ("Test Pattern  Test Pattern" in `01-default-texture.png`) | `SourceRow.qml:135-142`; `enginebridge.cpp` kindLabel | The badge prints the kind even when identical | C05 |
| Footer: "test_pattern · id 2" at 8 px mono + "+ Add Source" | `SourcesPanel.qml:305-326` | Debug identity in product UI | C05 |
| Add menu is positioned at `point.x - 150` with a fixed 190 px width | `SourcesPanel.qml:202-205`, `:331` | Hard-coded offset; overhangs a narrow dock | C05 |
| Empty: "No sources in the active scene" 11 px, no action | `SourcesPanel.qml:281-292` | No empty-state component | C07 |

### 2.6 Preview — `PreviewPanel.qml`

| Visible symptom | Where | Why | Fix |
|---|---|---|---|
| "PROGRAM PREVIEW" 10 px + 5 px dot + 8 px path chip + 11 px scene name | `PreviewPanel.qml:52-111` | Four labels, one of them a diagnostic | C06 |
| "ENGINE SHARED TEXTURE" is the widest chip in the app and it is a transport diagnostic | `PreviewPanel.qml:74-103` | Path state shown in the normal case | C06 |
| A default-style `ComboBox` ("Overlay: take 01") and a "Popup" button sit on the program canvas | `PreviewPanel.qml:224-273` | Proof-of-concept controls, not product actions | C06 |
| Clicking Popup opens a yellow test card: `#f2ffd84d`, 2 px `#ffe066` border, 17 px title | `PreviewPanel.qml:288-294` | A verify fixture left in the shipping tree | C06 |
| Footer: four 10 px mono run-ons including "N fps compositor" | `PreviewPanel.qml:335-392` | Duplicates the toolbar FPS chip | C06 |
| Empty stage text scales 20–38 px with 4 px tracking (rounded at `:190`) | `PreviewPanel.qml:178-195` | Size depends on dock width, not the ramp | C07 |

### 2.7 Controls — `ControlsPanel.qml`

| Visible symptom | Where | Why | Fix |
|---|---|---|---|
| "Controls" tab + "CONTROLS" eyebrow | `ControlsPanel.qml:188-195` | D2 | C03 |
| Four cards each with a 74×22 accent button; four equal primary actions | `ControlsPanel.qml:114-124` | Accent has no priority | C08 |
| Card title 10 px bold + state 9 px mono on the same line; summary 9 px mono; path 9 px mono | `ControlsPanel.qml:96-164` | Three type sizes at 10, 9 and 9 px in one 80 px card | C08 |
| "stream_start: invalid session JSON: unterminated object" printed in 9 px warn inside the panel | `ControlsPanel.qml:415-423`; `107-a11y-scene-row-graphite.png` | Raw bridge error, no dismiss/retry | C08 |
| Footer "outputs: running · 4 Hz snapshot · engine running" at 9 px | `ControlsPanel.qml:440-447` | Developer state | C08 |
| "4 HZ" chip at 9 px in the header | `ControlsPanel.qml:199-232` | Sampling rate is not a user fact | C08 |

### 2.8 Mixer — `MixerPanel.qml`, `ChannelStrip.qml`

| Visible symptom | Where | Why | Fix |
|---|---|---|---|
| Strip is 82 px wide with 4 px spacing; label 9 px uppercase with 0.5 px tracking elides ("DESKTOP AUD…", "MIC/AUX") | `MixerPanel.qml:223-227`, `ChannelStrip.qml:50`, `:89-99` | 3 strips + master in 720 px; the label gets 82 − 5 dot − 4 gap ≈ 73 px | C09 |
| Four readout sizes: dB 8 px, LUFS 7 px, loudness bar 54×4, meters 8 px wide | `ChannelStrip.qml:225-272` | 7 px is below any legibility floor (also `A11Y-AUDIT.md` §3.3) | C09 |
| M/S/MON row is 17 px high; widths 22+20+40 + 3 px gaps = 88 px inside an 84 px strip | `ChannelStrip.qml:274-335`, `:50` | The row must compress MON and rely on elide | C09 |
| Master reserves 214 px (26 % of the dock) for one fader and a column of 8/9/13 px text | `MixerPanel.qml:287-293`, `:442-565` | Fixed preferred/min/max widths; no priority | C09 |
| "RESET" is 17 px high, "Devices" 20 px, both in the same 40 px header | `MixerPanel.qml:317-329`, `:187-195` | Three button heights in one panel | C09 |
| Two meter widths: 8 px strips, 10 px master; both inside 26 px faders | `ChannelStrip.qml:180`, `MixerPanel.qml:402` | No meter token | C09 |
| Empty: "Waiting for engine mixer channels…" 10 px, no retry | `MixerPanel.qml:265-277` | D6 | C07 |

### 2.9 Properties — `PropertiesPanel.qml`, `TransformRow.qml`

| Visible symptom | Where | Why | Fix |
|---|---|---|---|
| "PROPERTIES" 10 px + "no selection" 8 px mono | `PropertiesPanel.qml:117-135` | D2, D1 | C03, C10 |
| Empty state is one 11 px sentence at the top-left, ~100 px of empty panel under it | `PropertiesPanel.qml:144-152`; `01-default-texture.png` | No icon/action | C07 |
| Populated: name 14 px, chips 9 px, mono 8 px, then four 40 px rows with 10 px labels and 9 px value chips | `PropertiesPanel.qml:160-228`, `TransformRow.qml:22`, `:43-96` | Six sizes under 11 px | C10 |
| Slider: 4 px track + 10 px round white handle; the mixer uses a 20×9 rect | `TransformRow.qml:108-136` vs `ChannelStrip.qml:156-169` | Two fader languages | C10 |
| Reset and Apply are two equal 22 px buttons at the bottom, plus an 8 px status line | `PropertiesPanel.qml:301-328` | No primary/secondary distinction | C10 |
| Sections do not exist: name/chips/transform are one undivided stack | `PropertiesPanel.qml:154-329` | No section-header component | C10 |

### 2.10 Settings — `SettingsDialog.qml`, `SettingsField.qml`, `SettingsDragSpin.qml`

| Visible symptom | Where | Why | Fix |
|---|---|---|---|
| 16 px title + 9 px schema subtitle + 22 px "config 0x00010000" chip | `SettingsDialog.qml:311-352` | Build metadata in the dialog header | C11 |
| Rail is 9 bordered 32 px buttons, 138 px wide, 2 px apart; selected adds a 1 px accent border + 20 % fill | `SettingsDialog.qml:447-495`, `FerrousButton.qml:79-88` | Buttons, not tabs | C11 |
| Focused rail row draws a 2 px white ring that replaces the accent border, so selection and focus are the same outline | `FerrousButton.qml:79-88`; `102-a11y-settings-rail-graphite.png` | Focus/selected not layered | C11 |
| Content: 13 px tab title, 9 px group label with a 1 px 60 % rule, 10 px row labels in a 196 px column, 26 px fields | `SettingsDialog.qml:616-664`, `:1107-1143`, `SettingsField.qml:321-336` | Whole form set 2–3 px below body | C11 |
| Row rhythm is 3 px between label row, control and 9 px help text | `SettingsField.qml:316-319`, `:746-757` | 3 px, no rule | C11 |
| Checkboxes are square 20 px stock boxes next to 26 px fields | `SettingsField.qml:356-365`, `:415-431` | Stock control | C11 |
| Body height is fixed at 375 px while the dialog is 590 px; the footer is 124 px (21 %) and includes a permanent "CLASSIC APP — Migrate from the classic app." row | `SettingsDialog.qml:440-444`, `:1379-1450` | One-time action + onboarding copy in the footer | C11 |
| Glass: selected scene row text is pale lavender on pale lavender; section labels are 9 px `faint` on `#241d42` | `62-settings-glass.png`; `Theme.qml:85-89` | Accent-on-accent fill at 20 %; meta at 9 px | C11 |

### 2.11 Stats / Performance — `StatsPanel.qml`, `PerformancePanel.qml`

| Visible symptom | Where | Why | Fix |
|---|---|---|---|
| "STATS"/"PERFORMANCE" eyebrow repeats the tab | `StatsPanel.qml:74-81`, `PerformancePanel.qml:200-207` | D2 | C12 |
| Stats rows are 10 px label / 10 px value / 8 px unit, 14–17 px tall, grouped in 2-column grid with 18 px column spacing; values sit at 62 % of a 460 px column, so label→value gap is ~250 px | `StatsPanel.qml:138-220` | No shared baseline or fixed value column | C12 |
| Progress bars are 3 px high and nearly invisible against `Theme.track` | `StatsPanel.qml:222-236`, `Theme.qml:283` | No contrast for the track | C12 |
| Performance stage rows are full-width 3 px accent bars at 100 % share, which read as a selected-row underline | `PerformancePanel.qml:481-493`; `71-performance-graphite.png` "Canvas copies" | Bar is the row, not a value | C12 |
| A whole paragraph, "PER-SOURCE COST IS NOT EXPOSED YET", sits in the panel at 8 px | `PerformancePanel.qml:565-590` | Engineering note shipped as UI | C12 |
| Hero chart is 104 px with only 100/50/0 % labels at 8 px | `PerformancePanel.qml:172-353` | Chart has no axis or plot padding vocabulary | C12 |

### 2.12 Dialogs — Rename, Pre-flight, Diagnostics, OBS import, Setup

| Visible symptom | Where | Why | Fix |
|---|---|---|---|
| Rename: 13 px title, 10 px hint of engineering copy, 12 px field, two 22 px buttons; no dim behind it | `RenameDialog.qml:16-20` (no `dim`), `:48-105` | Dialog does not use the modal layer | C13 |
| Pre-flight: 900×620 over a fully lit workspace; header carries a yellow "READY WITH WARNINGS" chip + "ABI 0x00010000"; rows are 74 px of 10/9/9 px text with a right-aligned action | `PreflightDialog.qml:20-21`; `79-preflight-graphite.png` | Three type sizes under 11 in one row; build metadata in header | C13 |
| Diagnostics: 9 px prose for the sharing warning, 9 px file list, 160 px note field with ~100 px dead below | `DiagnosticsDialog.qml:21-22`; `82-diagnostics-graphite.png` | Dev-facing copy set at meta size | C13 |
| Every dialog uses `Theme.surface` with a 1 px border and no shadow, so it floats flat on the preview | `SettingsDialog.qml:285-290`, `RenameDialog.qml:38-43` | No elevation token | C13 |
| Dialog geometry is fixed per file (900×660 diagnostics, 900×620 pre-flight, 940×720 OBS import) | `DiagnosticsDialog.qml:21-22` etc. | D8; already clamped for the window in `A11Y-AUDIT.md` §3.4 | C13 |

### 2.13 The status bar run-on — `StatusBar.qml`

One 26 px row, 13 text items plus 4 separators and the Re-scan button, 7 hard `Layout.maximumWidth`
clamps (`:47,60,80,101,115,125,162`), sizes 9 and 10 px. In `01-default-texture.png` the last item ("Qt 6 · Direct3D 11") is clipped mid-glyph at the
window edge; in `53-controls-panel.png` the dock path is clipped. Items in order: engine status,
state, event count, last event + payload, scene count, soundboard, last error, DLL path, Re-scan,
preview path + fps, dock status, theme, Qt/D3D, window size. The same event is also printed in the
toast 12 px above (`Main.qml:460-498`), so one engine event is shown twice within 30 px.

### 2.14 Toast — `Main.qml:460-498`

34 px tall, up to 560 px wide, 10 px mono, one line, `anchors.bottomMargin: 38` (12 px above the
status bar), no close, no stacking, and it overlaps the bottom of the right-hand dock column. Moving it
to the top (C14) removes both the status-bar collision and the dock-footer overlap. Error toasts use
only a 7 px dot and a warn border; there is no icon, no action, no persistence.

---

## 3. Token spec

All values below are **logical pixels**. Values in the "now" column are the current
`Theme.qml`/component value; values in "new" are the target.

### 3.0 Rules

1. **Geometry is theme-invariant except radii and uppercase labels.** Graphite, Glass and Broadcast
   share spacing, type, row heights, hit sizes and state alphas. Identity comes from colour, radius,
   glass film and `uppercaseHeaders`, not from a different density.
2. **One source of truth.** No `font.pixelSize` literal after Phase 1; no `radius: 8` literal;
   no `spacing: 6`.
3. **One accent-filled control per panel/dialog at rest** (the primary action). If a panel has no
   primary action, it has zero accent fills.
4. **Nothing below 9 px.** 7 and 8 px are removed, including the 4 uses at 7 px
   (`ChannelStrip.qml:243`, `SettingsField.qml:350`, and two badges).
5. **No new render passes.** No shadows on docked panels, no blur on dialogs, no animated layout.

### 3.1 Spacing scale

Add to `Theme.qml`; delete `pad`/`gap` as independent theme values (keep them as aliases for one
release so nothing breaks):

| Token | px | Use today (examples) | Replaces |
|---|---|---|---|
| `space1` | 2 | list row gap; icon optical nudge | `spacing: 2` (44×) |
| `space2` | 4 | badge inset; label→value | `spacing: 4` (37×) |
| `space3` | 8 | default gap | `Theme.gap` (8/9/8), `spacing: 6` (77×) |
| `space4` | 12 | panel padding; section gap | `Theme.pad` (12/9/10) |
| `space5` | 16 | dialog gutter; group gap | `spacing: 14/18` |
| `space6` | 24 | between sections; dialog header/footer padding | — |
| `space7` | 32 | empty-state block; hero spacing | — |

Remove 3, 5, 7, 9, 10, 14, 18 px as layout spacing (13 values today). Exceptions that stay:
1 px borders/rules, 2 px focus ring, 90 ms motion.

Concrete replacements that matter most:

- `SettingsField.qml:316-319` `spacing: 3` → `space1`+`space2`: 4 px between control and help,
  `space4` (12 px) between rows.
- `MixerPanel.qml:92-95` `anchors.margins: 8`, `spacing: 5` → `space3` (8) and `space3` (8).
- `ChannelStrip.qml:83` `spacing: 2` → `space1` (2) inside one control group; strip padding 8.
- `ScenesPanel.qml:134-137` margins `Theme.pad` 12, spacing `Theme.gap` 8 → `space4`/`space3`.
- `ControlsPanel.qml:73-83` card padding 8, spacing 3 → `space3` (8) padding, `space2` (4) spacing.

### 3.2 Type ramp

`Theme.qml:41-47` currently declares a dead egui ramp (none of the seven tokens is referenced). Replace
with a resolved integer ramp:

| Token | px | Line height | Weight | Family | Use |
|---|---|---|---|---|---|
| `fontMicro` | 9 | 12 | 400/600 | ui or mono | units, ids, badges, timestamps, kbd hints. Never prose. |
| `fontMeta` | 10 | 14 | 400/600 | ui | section eyebrows, help text, card meta, status bar, counts |
| `fontTable` | 11 | 15 | 400 | ui/mono | table cells, numeric readouts, mixer keys |
| `fontBody` | 12 | 16 | 400/600 | ui | list rows, field labels, form text, buttons; section labels at 600 |
| `fontTitle` | 13 | 18 | 600 | ui | panel/tab title, toolbar product name |
| `fontHeading` | 16 | 22 | 600 | display | dialog title only |
| `fontDisplay` | 22 | 28 | 600 | display | one hero number per screen (master peak; elapsed timer when added) |

Mapping from the current names:

| Current | New |
|---|---|
| `fontSmall` 10.5 | `fontMeta` 10 |
| `fontBody` 12.5 | `fontBody` 12 |
| `fontHeading` 16 | `fontHeading` 16 (unchanged) |
| `fontMono` 12 | `fontMono` 11 |
| `fontCaption` 10.5 | `fontMeta` 10 |
| `fontDock` 10 | `fontMeta` 10 |
| `fontDisplay` 26 | `fontDisplay` 22 |
| — | `fontMicro` 9, `fontTable` 11, `fontTitle` 13 (new) |

Weights: 400 regular, 600 semibold. **No 700 in UI text** — 9 px bold is muddy (Segoe UI Bold at
9 px is a filled blob). `Theme.displayFont` remains "Segoe UI Semibold"; apply it at 13+.

Line heights: apply `lineHeight` + `lineHeightMode: Text.FixedHeight` only to multi-line text (help,
prose, empty states) and table cells that need a fixed baseline. Single-line labels use the row
height, not `lineHeight`, to avoid churn.

Concrete effect, measured:

- Settings field label 10 → 12 (+2 px), help 9 → 10 (+1 px), section label 9 → 12 (+3 px).
- Stats row 10 → 11 with a 22 px fixed row (from 14–17 px).
- Mixer strip label 9 → 10, dB 8 → 9, LUFS 7 → 9.
- Scenes row label 12 stays; meta 9 stays (captions are allowed at 9 only as `fontMicro`).
- Buttons: compact text 10 → 11, height 22 → 24; normal text 12, height 30. The mixer keys are the
  documented exception (§3.7).

### 3.3 Radii

| Token | Graphite | Studio Glass | Broadcast | Maps to |
|---|---|---|---|---|
| `radiusPanel` | 12 | 14 | 6 | `Theme.radius` |
| `radiusControl` | 8 | 10 | 4 | `Theme.radiusSm` |
| `radiusBadge` | 4 | 6 | 3 | new `radiusXs` in each palette |
| `radiusPill(h)` | h/2 | h/2 | h/2 | new `Theme.pill(h)` function |

Glass 16 → 14 and 11 → 10: 16 is off the 2 px scale and makes a 12 px panel next to a 10 px control
look accidental; 14 keeps the softer Glass silhouette. Broadcast stays the hardest (6/4). Badges
(16–18 px high) use `radiusBadge`; controls and rows use `radiusControl`; pills (status chips, LIVE)
use `pill(height)`.

### 3.4 Borders and dividers

| Token | Value | Use |
|---|---|---|
| `borderWidth` | 1 | panel outline, input outline, chip outline |
| `dividerWidth` | 1 | section rule, table row rule |
| `focusWidth` | 2 | keyboard ring only |
| `Theme.lineSoft` | existing: Glass = 17 % lavender hairline; Graphite/Broadcast = 60 % of `border` | dividers |
| `dividerInset` | 12 px in panels, 0 in tables | `Theme.space4` / 0 |

Rules: no 2 px panel outline; no double border (badge inside chip); table rules are full-bleed
because they are the row structure, panel rules are inset 12 px. Selected list rows lose the
four-sided box and get a 2 px left accent bar instead (§3.6).

### 3.5 Elevation and glass

Add three levels. Only popups/overlays get shadows; docked panels never do (no extra blended quads in
the 60 fps path).

| Level | Surface | Border | Shadow | Used by |
|---|---|---|---|---|
| 0 panel | `panelFill` / `panel` | 1 px `lineSoft` | none | all dock guests |
| 1 popup | `popupFill` (opaque) | 1 px `border` | `0 8 24 rgba(0,0,0,0.45)` | Menu, ComboBox popup, ToolTip, device popup |
| 2 modal | `modalFill` (opaque) | 1 px `border` | `0 18 48 rgba(0,0,0,0.55)` + scrim | Settings, Rename, Pre-flight, Diagnostics, OBS import, Setup |

New resolved colours:

```
modalFill  = Glass ? "#1d1636" : active.panel     // Graphite #101318, Broadcast #141416
popupFill  = Glass ? "#241d42" : active.surface
scrim      = Glass ? rgba(0,0,0,0.45) : rgba(0,0,0,0.55)
shadowPopup = rgba(0,0,0,0.45)   shadowPopupY = 8   shadowPopupBlur = 24
shadowModal = rgba(0,0,0,0.55)   shadowModalY = 18  shadowModalBlur = 48
```

Glass identity rules (keep the theme, fix the readability):

- `panelFill` becomes a **violet film at 88 %**, not the current 4 % white
  (`Theme.qml:260` `rgba(1,1,1,10/255)`), so panel text sits on a known background regardless of
  which blob is behind it. Suggested base `#1a1330` at 0.88.
- `chrome` becomes `#17112a` at 0.72 for the toolbar/status bar only, so the blobs still read as
  light through the window edges.
- Dialog/popup surfaces are **opaque** (level 1/2). The three static blobs stay behind the docks; no
  new blur/MultiEffect pass anywhere.
- Graphite and Broadcast stay fully opaque; their identity is the neutral/console palette, not glass.

### 3.6 States

Applies to `FerrousButton`, row delegates, rail items, title-bar-adjacent actions, tool buttons.

| State | Fill | Border | Text | Motion |
|---|---|---|---|---|
| rest | `surface` | 1 px `border` | `muted` | — |
| hover | `hoverSurface` (8 % white) | 1 px `hoverBorder` (14 % white) | `text` | 90 ms colour |
| pressed | `pressedSurface` (14 % white) | 1 px `border` | `text` | 0 ms down |
| focus (keyboard) | rest fill | **2 px `text`** (on accent/danger fills: `accentInk`) | `text` | none |
| selected (toggle) | `accentSoft` | 1 px `accentDim` | `text` | 90 ms |
| selected (list row) | `accentSoft` | none + **2 px left accent bar** | `text`, 600 | 90 ms |
| current tab (dock) | — | 2 px accent line at the top edge of the panel | — | — |
| disabled | fill and border at 40 % | — | `faint` | none |
| danger | `rec` | transparent | `#120306` (5.15:1) | 90 ms |
| accent | `accent` | transparent | `accentInk` | 90 ms |

Add `disabledOpacity: 0.4` and a real `enabled` branch in `FerrousButton.qml`. The only fill alphas
are hover 0.08, pressed 0.14, selected 0.20 and disabled 0.40; no component invents 0.12. The 2 px ring
must not change layout (the background is anchored; the existing approach at `FerrousButton.qml:79` is
correct).

### 3.7 Density

| Surface | Row | Label | Meta | Padding | Gap | Exception |
|---|---|---|---|---|---|---|
| dock list (Scenes/Sources) | 30 | 12/600 | 10 | 12 | 2 (between rows) | — |
| panel action rail | 28 | 12/600 | 10 | 12 | 8 | icon buttons 24×24 |
| table (Stats/Performance) | 22 | 11 | 9 | 8 | 0 (1 px rule) | numbers mono 11 |
| form (Properties/Settings) | 36 | 12 | 10 help | 12 | 8 | field 28 |
| mixer strip | 92 wide | 10/600 | 9 | 8 | 6 | M/S/MON keys 22 high, 9/600 |
| settings rail | 36 | 12 | — | 12 | 0 | selected 2 px left bar |
| dialog | 28 control | 12 | 10 | 24 | 16 | footer 56, header 56 |

The mixer keys are the only sub-24 px control: 24 + 24 + 40 + 2×2 = 92 px exactly, so MON no longer
elides. Everywhere else the compact control is 24 px high with 11 px text.

### 3.8 Icon sizes and language

- Sizes: `iconSm` 12 (chevrons, dots, inline), `iconMd` 16 (rail/row actions), `iconLg` 20 (toolbar),
  `iconXl` 24 (empty states).
- Font: **Segoe MDL2 Assets**. It ships with Windows 10 and 11, is installed on this machine
  (`C:\Windows\Fonts\segmdl2.ttf`), and is a system font, not a dependency. Verify a glyph renders
  before committing; a wrong codepoint is a tofu box.
- Glyphs needed (MDL2): Add `E710`, Remove `E738`, Edit `E70F`, More `E712`, Search `E721`,
  Close `E711`, Detach `E8A7`, Maximize `E922`, Restore `E923`, ChevronDown `E70D`,
  Settings `E713`, Warning `E7BA`, Info `E946`, Lock `E72E`.
- Replace the lock emoji at `SourceRow.qml:145` (colour emoji breaks the monochrome language) and the
  three Unicode glyphs at `ScenesPanel.qml:164-186` / `SourcesPanel.qml:199-221`.
- Text-only buttons remain for Record/Stream/Settings (words are clearer than glyphs for primary
  actions). Icon-only buttons are allowed only in the 28 px rail and the toolbar's theme segmented
  control; each needs `Accessible.name` and a tooltip.

### 3.9 Theme identities (what may differ, what may not)

| | Graphite | Studio Glass | Broadcast |
|---|---|---|---|
| Palette | `#08090c / #101318 / #191e26`, accent `#6aa7ff` | `#05030c / #17112a / #241d42`, accent `#c084fc`, accent2 `#5eead4` | `#0a0a0b / #141416 / #1e1e22`, accent `#ff3b30`, accent2 `#ff8a3d` |
| Radius panel/control/badge | 12/8/4 | 14/10/6 | 6/4/3 |
| Panel surface | opaque | violet film 88 % + 3 static blobs | opaque |
| Section labels | 12/600 sentence case | 12/600 sentence case | 11/600 uppercase, 1.2 tracking (`uppercaseHeaders`) |
| Selected list row | accentSoft + left bar | accentSoft + left bar | accentSoft + left bar |
| Red means | live/rec/danger | live/rec/danger | **tally only** (LIVE, REC, Stop). Interactive accent is red at ≤ 20 % alpha, never a solid red button except Apply/primary |
| Motion | 90 ms colour only | 90 ms colour only | 90 ms colour only |
| Density/type/spacing | invariant | invariant | invariant |

Broadcast fix that preserves identity: the visibility eye stops using `accent` (`SourceRow.qml:66`
today) and uses `muted` when visible / `faint` when hidden. That removes ~6 saturated red glyphs from
a 6-source list and lets the red tally mean "on air" again. The Settings rail selected state becomes a
2 px red bar + 8 % fill instead of a 1 px red border around a red-tinted button.

### 3.10 `Theme.qml` change list

Add:

```
// taste is not a token; these are
readonly property int fontMicro: 9
readonly property int fontMeta: 10
readonly property int fontTable: 11
readonly property int fontBody: 12
readonly property int fontTitle: 13
readonly property int fontHeading: 16
readonly property int fontDisplay: 22
readonly property int fontMono: 11

readonly property int space1: 2 ... space7: 32
readonly property int rowDock: 30
readonly property int rowTable: 22
readonly property int rowForm: 36
readonly property int rowFormSlider: 44
readonly property int railHeight: 28
readonly property int controlSm: 24
readonly property int controlMd: 28
readonly property int controlLg: 32
readonly property int iconSm: 12
readonly property int iconMd: 16
readonly property int iconLg: 20
readonly property int iconXl: 24
readonly property int focusWidth: 2
readonly property real disabledOpacity: 0.4
readonly property color shadowPopup: Qt.rgba(0, 0, 0, 0.45)
readonly property int shadowPopupY: 8
readonly property int shadowPopupBlur: 24
readonly property color shadowModal: Qt.rgba(0, 0, 0, 0.55)
readonly property int shadowModalY: 18
readonly property int shadowModalBlur: 48
readonly property color modalFill: active.glass ? "#1d1636" : active.panel
readonly property color popupFill: active.glass ? "#241d42" : active.surface
readonly property color scrim: Qt.rgba(0, 0, 0, active.glass ? 0.45 : 0.55)
readonly property color disabledText: faint
function pill(h) { return h / 2 }
```

Change: `fontSmall/Body/Heading/Mono/Display/Caption/Dock` → the ramp above; `radiusSm` per theme;
each palette gains `radiusXs`; `panelFill`/`chrome` Glass alphas; `accentSoft` unchanged.

Remove: the dead egui sizes (10.5, 12.5, 26). Their names are referenced nowhere, so this is a
token-table change with no call-site migration.

---

## 4. Component fixes, in implementation order

Ordering is implementation order (dependencies first); §8 ranks the same fixes by visual impact and
hours. Every item lists files, exact values, and the reviewer check.

### C01 — Tokens + type sweep (5 h)

- Apply §3.1–3.3 to `Theme.qml`, then replace every `font.pixelSize: N` with the token that matches
  its role (not its number). Mechanical fallback: 7/8 → `fontMicro` (9); 9 → `fontMicro` if meta,
  `fontMeta` if label; 10 → `fontMeta` if secondary, `fontBody` if primary; 11 → `fontBody`;
  12 → `fontBody`; 13 → `fontTitle`; 14 → `fontTitle`; 16 → `fontHeading`; 17 → `fontHeading`
  (logo tile, centred); 26 → `fontDisplay`.
- Replace `spacing: 3/5/6/9/10/14/18` with the scale. Replace `radius: 8/11/4/3` literals with
  `Theme.radiusControl` / `radiusBadge`.
- Raise every fixed height that was sized for 7–10 px text to the §3.7 value: chips 16 → 20, list rows
  28/30 → 30, form fields 24/26 → 28, M/S/MON 17 → 22, master RESET 17 → 24. The two 7 px labels go to
  9; their containers grow with them (no elide).
- Add the regex gates from `A11Y-AUDIT.md` §3.5 and a `font.pixelSize` token lint.
- **Accept**: `grep -c "font.pixelSize: [0-9]"` is 0; distinct sizes are exactly {9,10,11,12,13,16,22};
  no 7/8 px remains; the build is warning-clean and the verify suite still passes.

### C02 — Button, chip, segmented, field states (3 h)

- `FerrousButton.qml`: implement §3.6 (disabled branch, pressed, focus, selected text). Add
  `property bool iconOnly: false` (24×24, 16 px glyph) and `property string icon: ""`.
- New `FerrousChip.qml` (height 20/22, `fontMeta` 10, 6 px dot, `radiusBadge`, optional action icon).
- New `FerrousSegmented.qml` (24 px high, 1 px outer border, 0 px inner gaps, selected `accentSoft`,
  no per-segment borders). Use for the three-theme switch and the Glass S/L/F switch.
- New `FerrousField.qml` wrapper for TextField/ComboBox/SpinBox: height 28, fill `surface`, radius
  `radiusControl`, 1 px border, 1 px accent on focus, 8 px horizontal padding, `fontBody` 12.
  Replaces the ad-hoc TextField/ComboBox/SpinBox fields and makes checkboxes/combos follow the
  language.
- **Accept**: a screenshot of one hovered, one pressed, one focused and one disabled button in each
  theme; disabled is visibly at 40 %; the focus ring is 2 px `text`; no layout shift on focus.

### C03 — Dock chrome + rail (3 h)

Decision (because KDDW cannot be restyled from our QML): the 30 px KDDW bar is neutral window chrome
in all three themes; the panel's own title is removed.

- `main.cpp`: set the application palette once to Graphite's neutral values (so KDDW title bars and
  tabs never inherit the Windows light palette) and the app font to `setPixelSize(12)` (from
  `setPointSizeF(9.5)`, `main.cpp:137-138`). KDDW title stays 12–13 px; tab text becomes 12.
- New `DockRail.qml` (28 px, `space4` left / `space3` right): count or status on the left, then a
  spacer, then 24×24 icon buttons `+ − ✎ ⋯`; top hairline 1 px `lineSoft`, replaced by a **2 px accent
  line when the panel is the current tab or has focus**. The `⋯` menu holds Close (Ctrl+W), Float
  (Ctrl+Shift+W), Maximize, Rename/Remove where applicable, so close/float become discoverable and
  keyboard-reachable without touching KDDW.
- Remove the in-panel eyebrow row in all 8 panels (`ScenesPanel.qml:139-150`, `SourcesPanel.qml:152-163`,
  `PreviewPanel.qml:52-63`, `ControlsPanel.qml:184-195`, `MixerPanel.qml:97-108`,
  `PropertiesPanel.qml:113-124`, `StatsPanel.qml:74-81`, `PerformancePanel.qml:198-207`,
  `FiltersPanel` header).
- Panel top hairline (`ScenesPanel.qml:125-132` and the copies in every panel) becomes the accent
  marker.
- What the 30 px KDDW bar will look like after the `setPixelSize(12)` change: title 12 px regular
  `text`, 5 px left inset and buttons sized by their PNG + 5 px (both fixed in KDDW's `TitleBar.qml:41`
  and `TitleBarButton.qml`), no focus tint because KDDW's stock bar ignores `isFocused`. The focused
  dock is signalled by the rail's 2 px accent line instead. Close/float stay mouse-only in the bar; the
  rail's `⋯` menu is the keyboard path.
- **Accept**: `01-default-texture.png` equivalent shows one title per dock, a 28 px rail, and a 2 px
  accent line on the active tab; no panel begins with the same word as its tab. Close/float reachable
  from `⋯` with the keyboard.

### C04 — Toolbar grouping + status chips (3 h)

- Keep 54 px. Groups separated by a 1 px `lineSoft` rule with 12 px margins: brand | scene | theme |
  View | Save layout | status | outputs.
- Delete the 9 px "THEME", "VIEW", "LAYOUT" labels (`Toolbar.qml:223-230,297-304,441-448`).
- Theme becomes `FerrousSegmented` (3 × 72/94/78 px at 11 px text); Glass S/L/F becomes a 3-segment mini control
  shown only in Glass.
- Layout Save/Restore/Reset becomes one 92 px "Layout" menu button with three items.
- Brand subtitle removed; the product name becomes 13/600 (`fontTitle`).
- Chips: exactly one status chip (`Ready` / `No engine`, 6 px dot, `fontMeta`, tooltip = current
  `engineBridge.status`). FPS moves out (Preview footer and status bar already report it).
- "Child HWND fallback" moves to **View → Diagnostics**, not the toolbar.
- **Accept**: at 1440 px and at 1100 px the toolbar has no elided label and no more than one
  accent-filled button (Record); the theme switch reads as one control, not three boxes.

### C05 — Scenes and Sources rows + footers (6 h)

- Row = 30 px, `space4` left (12), `space3` right (8), 6 px gap: leading 16 px action slot, 12 px
  label (`fontBody`, 600 when selected), trailing `fontMicro` meta; selected = accentSoft fill + 2 px
  left accent bar; no four-sided border. Keyboard focus = 2 px `text` ring.
- Scenes meta: `LIVE` becomes a 34×16 pill (`live` at 18 % fill, `live` text 9/600, 4 px dot) when
  active; otherwise `"N src"` at 10 px.
- Sources: visibility becomes a 16 px eye icon (`E7B3`/`E7B4` — verify) using `muted`/`faint`, not
  accent; kind badge shows only if `kindLabel !== name`; lock icon 12 px `E72E`.
- Footers: delete the 8 px mono status lines (`ScenesPanel.qml:251-258`,
  `SourcesPanel.qml:305-315`, `PropertiesPanel.qml:321-328`). Keep errors; move ids/bytes/paths to the
  dock `⋯` → "Details" tooltip. Remove the duplicate footer Add (header `+` is the only add).
- Fix the add-menu anchor: clamp x to `[8, root.width - menu.width - 8]` (`SourcesPanel.qml:202-205`).
- Empty states use C07.
- **Accept**: 3 scenes + 6 sources screenshot in Graphite/Glass/Broadcast shows no clipped kind label,
  no duplicate Add, no 8 px footer; the selected row shows a left bar, not a box.

### C06 — Preview chrome (3 h)

- Rail replaces the eyebrow; to its right: chip only when abnormal (`CPU FALLBACK`, `NATIVE CHILD`,
  warn), otherwise a 6 px `live` dot + "Live" at 10 px; scene name 12 px.
- Delete the demo ComboBox + "Popup" button and the yellow card from the shipping path
  (`PreviewPanel.qml:224-331`). Keep them behind `verifyMode` only if the verify suite needs them.
- PROGRAM badge: 20 px, 10/600, `live` text + 6 px dot, not 9 px letterspaced.
- Footer: three items at 10 px (`1920 × 1080`, `60 fps target`, `N fps compositor`), right-aligned
  status only when abnormal. Remove the duplicated path text.
- Empty stage: 24 px icon, 13/600 title "No preview yet", 12/16 body "The engine is not publishing
  frames.", 28 px "Diagnostics" button; max width 280; vertical position 40 % (not absolute centre).
- **Accept**: a normal run shows no "ENGINE SHARED TEXTURE", no "Popup", no yellow card; the stage
  carries one 20 px badge; the footer is one line.

### C07 — Empty / loading / error states (3 h)

New `FerrousEmptyState.qml`: icon 24 (`faint`), title `fontTitle` 13/600, body `fontBody` 12/16
`muted` max 280 px, one primary action (28 px) + one text action, block centred at 40 % height.

| Panel | Title | Body | Primary | Secondary |
|---|---|---|---|---|
| Scenes (engine off) | "The engine is not running" | "Scenes and sources load when ferrous_ffi.dll is available." | "Re-scan" | "Diagnostics" |
| Scenes (none) | "No scenes yet" | "Scenes are what you switch live. Start with a blank one." | "New scene" | "Import from OBS…" |
| Sources | "No sources in Main Scene" | "Add a display, a window or a test pattern to start building this scene." | "Add source" | — |
| Properties (none) | "Nothing selected" | "Select a source to edit its transform, or add one." | "Add source" | — |
| Mixer (engine) | "No mixer channels yet" | "The engine has not published its audio mixer." | "Retry" | "Diagnostics" |
| Preview | "No preview yet" | "The engine is not publishing frames to the preview." | "Diagnostics" | — |

Loading uses a 16 px spinner + "Starting engine…" at 12 px (no layout jump: same block height).
**Accept**: each state fills ≤ 280 px wide, is vertically at 40 %, and every state has at least one
action; screenshot per theme for Scenes/Sources.

### C08 — Controls cards (3 h)

- One card style: `surface`, `radiusControl`, 1 px `border` (`accentDim` only when running), 12 px
  padding, 6 px gap; title 12/600 + state 10 `fontMeta`, button 24 px.
- Only Record is accent-filled at rest; Stream/Replay/VCam are neutral; running turns the same button
  `danger` (Stop). Remove the four-accent-button wall.
- Error: 12/16 `warn` inside the card + a 24 px "Diagnostics" button; dismiss with a 16 px close. No
  raw JSON in the panel (fix the session-JSON error separately; the UI must not print it).
- Remove the "4 HZ" chip; the header shows "3 outputs running" or nothing. The footer status line
  becomes a 10 px `fontMeta` "Engine ready · 3 outputs" or is removed when normal.
- **Accept**: `53-controls-panel.png` equivalent shows one accent button, card heights that differ
  only by content, and no 9 px path line unless a recording is active (then 10 px, elided middle).

### C09 — Mixer (5 h)

Layout at 720 px:

```
[ channel list, 3 × 92 + 2 × 6 = 288 ]  |  1 px rule  [ master 176 ]
```

- Strip 92 wide (`MixerPanel.qml:224` delegate width 82 → 92; `ChannelStrip.qml:50` implicitWidth 84
  → 92), gap 6 (from 4), padding 8.
- Label 10/600, single line, elided; full name in tooltip. Remove `toUpperCase()` at
  `MixerPanel.qml:227`; use the engine's own casing (uppercase at 10 px with 0.5 tracking is what turns
  "Desktop Audio" into the "DESKTOP AUD…" ellipsis at 62 px of available label width).
- Fader: 26 px hit area, 6 px track (from 4), 20×10 handle (from 20×9), `accent` fill; meter 8 px
  (unchanged) with a 2 px gap; meter well 1 px `border`, fill uses `meter/meterHot/meterPeak`.
- Readouts: dB 9/600 mono, LUFS 9 mono on one line ("I −70.0"), 4 px loudness bar 56 px wide.
  Delete the 7 px line.
- M/S/MON: 22 px high, 9/600, widths 24/24/40, 2 px gap = 92 exactly. M uses `danger` when muted,
  S uses `accent` when soloed, MON uses `accentSoft` (not a third saturated pill). Tooltips stay.
- Master: 176 px (from 214), fader 26 + meter 10 + 12 px gap; peak 16/600 mono (hero), rms/gain 10
  mono, I/TP/LRA as two rows of 10 px with 9 px labels, device line 10 px `muted` (not 8).
  RESET becomes 24 px. "Devices" 24 px (one button height).
- **Accept**: 6 channels at 1440 shows "DESKTOP AUDIO", "MIC/AUX", "SOUNDBOARD" untruncated; MON is
  fully visible; only one 16 px number in the master; the M/S/MON row is visually one group of three.

### C10 — Properties sections and rhythm (4 h)

- Section header component: 28 px, label 12/600 (`fontBody` at weight 600), 1 px rule under, 12 px
  inset. Sections: "SOURCE" (name + chips + kind line), "TRANSFORM" (X/Y/Scale/Opacity), "ACTIONS" is
  not a section — Reset/Apply live in a 56 px footer with a 1 px rule.
- Row: 36 px minimum for label + field, 44 px for label + slider; label 12 `muted` left, value chip
  28 px mono 11 right, slider 20 px below; slider track 6 px, fill `accentDim`, handle 10 px circle
  (`accent` when pressed). This is the single slider language for forms; the mixer fader is the other
  and only for audio.
- Chips: 20 px high, `fontMicro` 9 (kind), Visible/Filters 24 px (compact).
- Remove the 8 px "kind · native 1280 × 720" line; it becomes a 10 px second line under the name or
  a tooltip. Remove the 8 px collection status at the bottom.
- Empty state per C07; the "no selection" 8 px label goes away (the empty state says it).
- **Accept**: a populated Properties screenshot shows exactly three type sizes (13 title, 12 label,
  11 mono value) and a 12 px gap between sections; one accent button (Apply).

### C11 — Settings (5 h)

- Header 56 px: title 16/600, subtitle 11/16 `muted` "Changes apply live." (delete
  "Generated from ferrous.config.schema/1 · 8 tabs · 64 fields"); `config 0x…` becomes a tooltip on
  the title, not a chip.
- Rail 148 px, rows 36 px, no borders, left-aligned 12 px text, 8 px icon slot; selected = 2 px accent
  left bar + 8 % fill; hover = 8 % white; focus = 2 px `text` ring **inside** the row so selection is
  still visible (ring must not replace the bar).
- Content: tab title 13/600 (already), section header 32 px (label 12/600 `fontBody`, rule full-width,
  no 60 % opacity), row 36 px with 12 px label in a 200 px column, field 28 px, help 10/14 `faint` 4 px
  under the field, row rule 1 px `lineSoft` between rows.
- Checkboxes: 18 px rounded 4 px box, accent fill + `accentInk` check when on, 12 px label to the
  right (new `FerrousCheck.qml`). Combos and fields use `FerrousField`.
- Footer 56 px: error summary (10 px) + Restore defaults / Revert / Apply (28 px). Move
  "Migrate from the classic app." to Advanced as one 28 px row; delete the 3-line explainer.
- Body uses `Layout.fillHeight` instead of fixed 375, so the 68 px recovered from the footer goes to
  content. Default height 620 (min 480), width 760 (min 560).
- Glass: `modalFill` opaque; caption/section colours per §3.9; no accent-on-accent text.
- **Accept**: `61/62/63-settings-*.png` equivalents show 9 rail rows as tabs (one selected, one
  focused), no build metadata, no empty gap under the last row, and the Apply button is the only
  accent fill.

### C12 — Stats and Performance tables (4 h)

- Remove the panel eyebrow; the tab is the title. Top-right: 10 px `stats: 250 ms · 120 samples`
  (keep) and "Choose stats" as a 24 px icon+label button (20 px icon).
- Stats: row 22 px, label 11 `muted` left, value 11 mono right-aligned in a fixed 96 px column, unit
  9 in a 28 px column, 1 px rule; 2-column grid only above 640 px, 1 column below; 12 px section gap.
  Progress bar 4 px high with `track` at 12 % white; keep 3 status colours.
- Performance: chart 104 px with 8 px labels stays, but add 12 px plot padding and a 1 px baseline.
  Stage rows 22 px: label 11, value 11 mono in 96 px, share bar 48×4 after the value (not full width).
  Top list 22 px rows. Delete the "PER-SOURCE COST IS NOT EXPOSED YET" paragraph; put it behind an
  16 px info icon tooltip at the section header.
- **Accept**: a 720×820 capture shows no full-width accent underline, no 8 px paragraph, and values
  aligned in one column across rows.

### C13 — Dialogs (4 h)

New `FerrousDialog.qml` used by Rename, Pre-flight, Diagnostics, OBS import, Setup, First-run:
header 56 (title 16/600, subtitle 11/16), body 12/16 with `ScrollView`, footer 56 (1 px rule,
secondary left, primary right, 28 px buttons), `modalFill`, 1 px `border`, `radiusPanel`, level-2
shadow, scrim 55 % in Graphite/Broadcast and 45 % in Glass (`dim: true` is not enough today; Rename has
none).
- Rename: 380 wide, title 16, no engineering hint (the hint becomes a 10 px field description),
  field 28 px, buttons 24/28.
- Pre-flight: header chip `READY WITH WARNINGS` at 10/600 (no `ABI` chip), rows 32 px + rule, action
  24 px, body 12, result summary 10 mono; the three type sizes under 11 become two (12/10).
- Diagnostics: warning banner 12/18 in a `warn` at 12 % fill, file rows 24 px with 11 px names and
  10 px sizes, notes field 120 px, no dead space below.
- **Accept**: each dialog has a scrim, a shadow, a 56 px header and a 56 px footer; no dialog body
  text below 10 px; buttons are 28 px except Rename's compact pair.

### C14 — Status bar + toast + diagnostics (2 h)

- Status bar items, left: 6 px state dot, "Engine ready"/"No engine" 10 px, last error (1 line, 10 px
  `warn`, click → Diagnostics), spacer, preview fps 10 px, 24 px "Diagnostics" icon button.
  Everything else moves to the diagnostics overlay: event count/last event, scene count, soundboard,
  DLL path, dock status, theme name, Qt/D3D, window size, Re-scan (the overlay already exists as the
  Save diagnostics dialog; add a read-only tab or open `DiagnosticsDialog`).
- Add the `Diagnostics` action to View (icon `E713`/`E946`), Ctrl+Shift+D, persisted in
  `ui.diagnostics` (default off). `--verify` and `--diagnostics` force it on.
- Toast: top-centre 12 px below the toolbar, 420 px max, 44 px high, a 3 px status bar on the leading
  edge, icon 16 (`ok`/`warn`), message 12/16 max 2 lines, close 16 px; errors persist until dismissed;
  successes auto-dismiss at 4 s; only one at a time (replace in place, no stacking). Moving it off the
  bottom removes the status-bar collision and the dock-footer overlap in one change.
- **Accept**: at 1100 px the status bar has no clipped item and no event text; one toast is on screen
  at most; the event is not printed twice.

### C15 — Debug chrome checklist (applied inside C04–C14, no separate edit)

| String | Today | Decision |
|---|---|---|
| `engine: GPU · v1.1.6 · N scene` | `Toolbar.qml:484-490` | toolbar shows `Ready`; version/GPU/scene count in tooltip + diagnostics |
| fps chip | `Toolbar.qml:473-482` | diagnostics + preview footer |
| `Child HWND fallback` | `Toolbar.qml:492-498` | View → Diagnostics only |
| `4 HZ` | `ControlsPanel.qml:199-232` | removed; state text instead |
| `3 CH · 38 HZ` | `MixerPanel.qml:110-150` | `3 ch`; rate in tooltip |
| `FFI ready` | `FiltersPanel.qml` header | removed; warn banner only when unavailable |
| `config 0x…` | `SettingsDialog.qml:335-352` | tooltip |
| `Generated from …` | `SettingsDialog.qml:319-326` | removed |
| `saved collection.json (2801 bytes)` | `ScenesPanel.qml:253` | `⋯` → Details tooltip |
| `test_pattern · id 2` | `SourcesPanel.qml:307-315` | `⋯` → Details tooltip |
| `outputs: running · 4 Hz snapshot · engine running` | `ControlsPanel.qml:442` | removed when normal |
| `stats: sampling · 250 ms · 120 samples` | `StatsPanel.qml:105` | diagnostics only |
| `ENGINE SHARED TEXTURE` | `PreviewPanel.qml:93` | only `CPU FALLBACK` / `NATIVE CHILD` warn chips |
| `Popup` + yellow card | `PreviewPanel.qml:267-331` | `--verify` only |
| `Qt shell · connected slice` | `Toolbar.qml:170` | removed |
| `PER-SOURCE COST IS NOT EXPOSED YET` | `PerformancePanel.qml:569` | info tooltip |
| `Qt 6 · Direct3D 11`, window size, theme name | `StatusBar.qml:178-208` | diagnostics |
| stream-start JSON error | `ControlsPanel.qml:417-422` | diagnostics log; card shows "Start failed — open Diagnostics" |

---

## 5. Do not

- Do not add HDR, 10-bit, a light/system theme or a fourth palette. Three themes stay.
- Do not add a new window. Dialogs stay in-window `Popup`s; no new top-level windows, no projector
  work here.
- Do not add a dependency: no icon package, no chart library, no font bundle. Segoe MDL2 Assets is a
  system font already present.
- Do not patch or vendor KDDW's `TitleBar.qml`/`TabBar.qml`; the module is deployed by
  `tools/package-qt.ps1`. Work with the 30 px neutral bar.
- Do not add shadows to docked panels, blur to dialogs, or animated geometry. `GPU-BUDGET.md`: no new
  pass; popup shadows are single blended quads, not a blur pass.
- Do not change engine/FFI behaviour to make a screen look better (e.g. no fake channels, no fake
  per-source cost, no placeholder CPU numbers).
- Do not change the toolbar's 54 px height or the dock layout manifest. This is a visual pass, not a
  layout redesign.

---

## 6. Acceptance and screenshot matrix

### 6.1 Reviewer checklist (applies to every item)

1. The screen contains **no text below 9 px** and no prose at 9 px.
2. One accent-filled control per panel/dialog at rest.
3. No `SCREAMING` label repeats the tab/title; section labels are sentence case except Broadcast.
4. Selected row = fill + 2 px left bar; focused row = 2 px `text` ring; both visible at once.
5. No developer string from the C15 table is visible in a normal run.
6. No clipped label, no elided button text, at 1440 and at 1100 px.
7. Disabled controls are visibly 40 % and do not react to hover.

### 6.2 Screenshot matrix (after set)

Capture at 1456×899 (default) and 1440×860 (verify harness) into `ui-qt/build/verify/` using the
existing `--verify` naming. "Before" files already exist for most rows.

| # | Screen | State | Graphite before → after | Glass after | Broadcast after |
|---|---|---|---|---|---|
| 1 | Main | default, 3 scenes, 6 sources | `01` → `200-main-graphite.png` | `201-main-glass.png` | `202-main-broadcast.png` |
| 2 | Scenes | empty + populated | new → `203-scenes-empty-graphite.png`, `204-scenes-populated-graphite.png` | `205`, `206` | `207`, `208` |
| 3 | Sources | selected + hidden + lock | `22` → `209-sources-selected-graphite.png` | `210` | `211` |
| 4 | Preview | live + no texture + fallback | `01`/`107` → `212-preview-live-graphite.png`, `213-preview-empty-graphite.png` | `214`, `215` | `216`, `217` |
| 5 | Controls | idle + running + error | `53` → `218-controls-idle-graphite.png` | `219` | `220` |
| 6 | Mixer | 3 ch + solo + 6 channels | `54`/`91` → `221-mixer-graphite.png`, `222-mixer-solo-graphite.png` | `223` | `224` |
| 7 | Properties | empty + populated | `01`/`22` → `225-properties-empty-graphite.png`, `226-properties-populated-graphite.png` | `227`, `228` | `229`, `230` |
| 8 | Settings | General + search + focus ring | `61`/`64` → `231-settings-graphite.png`, `232-settings-search-graphite.png`, `233-settings-focus-graphite.png` | `234`–`236` | `237`–`239` |
| 9 | Stats / Performance | default + 6 sources | `69`/`71` → `240-stats-graphite.png`, `241-performance-graphite.png` | `242`, `243` | `244`, `245` |
| 10 | Dialogs | Rename + Pre-flight + Diagnostics | `23`/`79`/`82` → `246-rename-graphite.png`, `247-preflight-graphite.png`, `248-diagnostics-graphite.png` | `249`–`251` | `252`–`254` |
| 11 | Toolbar | focus on each theme segment + disabled stream | `101`/`103`/`105` → `255-toolbar-focus-graphite.png` | `256` | `257` |

Also capture, but not per theme: `258-main-1100x700-graphite.png` (no clipping at the minimum) and
`259-main-125pct-1366x768.png` (Phase 3).

**Acceptance of the evidence set:** every row exists, the same scene/source fixture is used for all
three themes, and each image shows the reviewer checklist items (a reviewer opens 200, 204, 221, 231,
240 in that order).

---

## 7. Sequencing and the lock

### Phase 0 — lock and before evidence (2 h, no source edits)

Freeze `ui-qt`. Capture the missing "before" states (Scenes/Sources/Properties/Mixer empty, preview
without texture, disabled button). Re-read `Theme.qml` with the implementer and agree §3 as the single
source of values. **No source file changes.**

### Phase 1 — tokens and components (13 h)

C01 tokens+type (5), C02 button/chip/segmented/field (3), C03 dock rail + headers (3), C14 status bar +
toast + diagnostics flag (2). Exit: the shell builds, the verify suite passes, the main/controls/settings
screenshots show the new chrome in all three themes, and no panel has a duplicate title.

### Phase 2 — screens (40 h)

C04 toolbar (3), C05 Scenes/Sources (6), C06 Preview (3), C07 empty/loading/error states (3), C08
Controls (3), C09 Mixer (5), C10 Properties (4), C11 Settings (5), C12 Stats/Performance (4), C13
dialogs (4). Exit: the §6 matrix is complete; `cargo` is untouched, so the Rust tests are unaffected;
the Qt build is warning-clean.

### Phase 3 — DPI and NVDA tail (8–12 h)

125 % and 150 % at 1366×768 (window minimum 1100×700 is already clamped; verify the dock split, the
Settings footer and the mixer at 1092×614), mixed-DPI with a floating dock + WebView2 + VST3, an NVDA
pass (Scenes/Sources read order, Settings rail, mixer faders, dock tabs, the preview), reduced-motion,
and the integer-size/token lints in CI.

### The lock answer

**None of C01–C15 is safe while another agent edits `ui-qt`.** Reasons, all mechanical:

- `Theme.qml` is a `pragma Singleton` imported by every QML file; C01 changes tokens read by all 43
  QML files. A concurrent edit to any panel will conflict on the token names.
- `FerrousButton.qml` is instantiated in every panel and dialog (toolbar, Scenes, Sources, Controls,
  Settings rail, mixer keys, dialogs). C02 changes its state model; a concurrent screen edit will
  re-test a different button.
- C03 removes one header row from every panel and adds `DockRail` to each; it touches all 16 dock
  guests and `Main.qml`.
- The type sweep touches 580 `font.pixelSize` declarations; a concurrent edit to a panel will be
  overwritten by the sweep or produce a merge conflict.
- The screenshot matrix must be captured from one tree. Two agents editing `ui-qt` makes every
  before/after pair invalid.

Safe while `ui-qt` is locked: this document, the `docs/README.md` index line, the Phase 0 captures,
and review of the before set. Nothing else.

---

## 8. Ten largest visual-impact fixes, with estimates

Ranked by impact first (screen area × repetition, 1–5), then by estimated hours. The best
impact-per-hour items are C15, the status-bar half of C14, and C03; they come early because they are
cheap as well as broad, not because they are the only large ones.

| Rank | Fix | Impact | Hours | Why it ranks |
|---|---|---|---|---|
| 1 | C03 remove the duplicate dock header + 28 px rail | 5 | 3 | every screen, every dock, the same word stops appearing twice; best impact/hour of the large items |
| 2 | C01 type ramp (kill 7/8 px, body 12) | 5 | 5 | 87.6 % of text moves one step |
| 3 | C04 toolbar grouping + one status chip | 4 | 3 | 54 px used by 13 targets; 120 px of labels removed |
| 4 | C15 delete dev strings / test popup / duplicate paths | 4 | 1.5 | 18 rows across the most-viewed pixels |
| 5 | C14 status bar cut + diagnostics flag | 4 | 1.5 | removes the 13-text run-on and the clipped last item |
| 6 | C02 disabled/hover/focus/selected states | 3 | 3 | the shell stops looking unresponsive |
| 7 | C07 empty/loading/error states | 3 | 3 | 4 panels stop being blank rectangles |
| 8 | C10 Properties sections and row rhythm | 3 | 4 | the most-edited dock after Scenes |
| 9 | C12 Stats/Performance tables | 3 | 4 | two 720×820 screens read as tables instead of run-ons |
| 10 | C09 mixer strip 92 + M/S/MON 22 + master 176 | 3 | 5 | the densest screen, 3 truncated labels fixed |

Just outside: C11 Settings rail (3 / 5 h), C06 Preview chrome (3 / 3 h but a single dock), C13 dialogs
(3 / 4 h), C05 Scenes/Sources rows (2 / 6 h), C08 Controls cards (2 / 3 h), C14 toast (2 / 0.5 h, folded
into C14 above).

---

## Appendix A — measured facts used above

- `font.pixelSize` literals (580): 7 px 4, 8 px 129, 9 px 222, 10 px 153, 11 px 43, 12 px 8, 13 px 11,
  14 px 2, 16 px 6, 17 px 2. 508/580 = 87.6 % at 8–10 px. Body 12 px = 8 uses.
- `spacing:` values (excluding `letterSpacing`): 0×29, 1×15, 2×44, 3×27, 4×37, 5×34, 6×77, 7×1, 8×61,
  10×18, 12×3, 14×1, 18×1. Thirteen distinct values; 6 px alone is 77 uses.
- Dock chrome: KDDW title 30 px (`TitleBar.qml:32`), tab bar 34 px (Qt Basic), panel eyebrow 20 px →
  50–84 px of header before content.
- Settings: 590 px dialog (`SettingsDialog.qml:41`), 50 px header (`:303`), 38 px search (`:371`),
  375 px body (`:442`), 124 px footer (`:1384`). Rail 138 px, 32 px rows, 2 px gaps (`:448-457`).
- Mixer: 82 px delegate (`MixerPanel.qml:224`), 84 px implicit strip (`ChannelStrip.qml:50`), 88 px of
  M/S/MON in 84 px, 214 px master (`MixerPanel.qml:289`), 7 px LUFS (`ChannelStrip.qml:243`).
- Status bar: 26 px (`StatusBar.qml:13`), 13 text items + 4 separators + Re-scan, 7 `maximumWidth`
  clamps.
- Toast: 34 px height, bottom margin 38, max width 560 (`Main.qml:468-471`).
- Glass panels: `panelFill` = 10/255 white (`Theme.qml:260`); `chrome` = 7/255 (`:259`).
- Broadcast accent-on-accent: rail selected = `accentSoft` + 1 px accent border; visibility glyph uses
  `Theme.accent` (`SourceRow.qml:66`).

## Appendix B — file index for the implementer

`ui-qt/Theme.qml` · `FerrousButton.qml` · `Toolbar.qml` · `StatusBar.qml` · `Main.qml` (toolbar
`:764-851`, toast `:460-498`, docks `:1039-1252`, status bar `:1254-1257`) · `ScenesPanel.qml` ·
`SceneRow.qml` · `SourcesPanel.qml` · `SourceRow.qml` · `PreviewPanel.qml` · `ControlsPanel.qml` ·
`MixerPanel.qml` · `ChannelStrip.qml` · `PropertiesPanel.qml` · `TransformRow.qml` ·
`SettingsDialog.qml` · `SettingsField.qml` · `StatsPanel.qml` · `PerformancePanel.qml` ·
`RenameDialog.qml` · `PreflightDialog.qml` · `DiagnosticsDialog.qml` · `FiltersPanel.qml` ·
`main.cpp` (palette + font, `:132-141`).

---

## 9. Phase 1 implementation status (2026-12-04)

Phase 1 was implemented on `ui/modern-shell` against this document, tokens first. Nothing in
`crates/**`, `tools/**`, `installer/**` or other docs was touched.

### 9.1 Landed

| Item | What changed |
|---|---|
| C01 tokens | `Theme.qml`: integer type ramp (`fontMicro` 9 … `fontDisplay` 22, `fontMono` 11), `space1`–`space7`, `rowDock/rowTable/rowForm/rowFormSlider`, `railHeight` 28, `controlSm/Md/Lg`, `iconSm/Md/Lg/Xl`, `focusWidth`, `disabledOpacity`, popup/modal/scrim/shadow tokens, `radiusPanel/Control/Badge` (Glass 14/10, Broadcast 6/4/3), `pill(h)`. `pad`/`gap` are aliases of `space4`/`space3`. Glass `panelFill` is the 88 % violet film and `chrome` 72 %; dialogs use `modalFill`. Every `font.pixelSize` literal in `ui-qt/*.qml` was replaced by a token (0 literals, 0 fractional); spacing literals were mapped onto the scale. |
| C02 (partial) | `FerrousButton`: real disabled state (40 %, faint text, inert hover), pressed/hover/selected text, 2 px `text` focus ring, `iconOnly` 24×24 with a 16 px Segoe MDL2 `glyph`, computed radius. New `FerrousSegmented` (one outer border, no per-segment borders, `PageTab` semantics) and `FerrousEmptyState`. `FerrousChip`/`FerrousField`/`FerrousCheck` were not added (they belong to C11). |
| C03 docks | In-panel eyebrow removed from Scenes, Sources, Preview, Controls, Properties, Mixer, Stats, Performance and Filters; replaced by a new 28 px `DockRail` (left fact, `+ − ✎` icon actions, `⋯` menu with Float/Close). The rail draws the 2 px accent line when its dock is focused; the stock KDDW title bar is untouched. Each panel forwards `dockCommand(...)` to `Main.qml`, which owns the KDDW objects. `main.cpp` seeds the application palette with Graphite neutrals (KDDW's `SystemPalette` chrome) and sets the app font to 12 px pixels. |
| C04 toolbar | Group rules; brand subtitle removed, product name 13/600; theme switch is one `FerrousSegmented` (Glass S/L/F is a second segmented control, Glass only); Save/Restore/Reset collapsed into one "Layout" menu; exactly one status chip (Ready/Starting/No engine, detail in tooltip); FPS chip and the "Child HWND fallback" button removed (fallback now View → Native child preview); Record is the only accent fill. |
| C05 (partial) | Rows are 30 px with a 12 px leading inset; selected rows are an `accentSoft` fill plus a 2 px left accent bar (no four-sided box); keyboard focus is a 2 px `text` ring. Scenes meta is a 34×16 LIVE pill or "N src"; Sources uses the MDL2 eye in `muted`/`faint`, shows the kind badge only when it differs from the name, and the lock glyph is MDL2. Both panels gained C07 empty states; the 8 px status footers, the duplicate "Add" footer and the 8 px kind/id line are gone; the add menu is clamped to the dock. |
| C06 | Preview railtitle replaces the eyebrow; the "ENGINE SHARED TEXTURE" chip is gone (only `Native child fallback`/`CPU fallback` when abnormal); the demo ComboBox + Popup and the yellow test card are `verifyMode`-only; PROGRAM is a 20 px badge with a 6 px dot; the footer is three 10 px facts; the empty stage is the C07 block. |
| C07 | `FerrousEmptyState` used by Scenes (engine off / none), Sources, Properties, Mixer and Preview, each with at least one action. |
| C08 | Controls cards: 12 px padding, title 12/600 + state at 10, 24 px buttons, only Record accent-filled at rest, running state is `danger`; "4 HZ" chip and the footer status run-on removed; a failed stream start shows "Start failed — open Diagnostics" with the engine message as a tooltip. |
| C09 mixer | Strip 92 px (gap 8, padding 8), engine casing instead of `toUpperCase()`, label 10/600 elided with the full name in the tooltip; fader 26 px well / 6 px track / 20×10 handle; dB and LUFS at 9 px (the 7 px line is gone); loudness bar 56 px; M/S/MON 22 px at 24+24+40 with 2 px gaps = 92 px exactly; master 176 px, peak 16/600, RESET 24 px; the fader shrinks first so a short dock cannot clip the keys. |
| C10 (partial) | Properties: rail, SOURCE/TRANSFORM section headers (12/600 + rule), 13/600 name, 20 px kind badge, 10 px second line, 28 px value chips at mono 11, 44 px slider rows with a 10 px handle, and a footer with one accent Apply. |
| C12 (partial) | Stats: rail, 22 px rows, label 11, value mono 11 in a fixed 96 px column, unit 9 in a 28 px column, 4 px progress bars on a 12 % track. Performance: rail; the "PER-SOURCE COST IS NOT EXPOSED YET" paragraph became a 12 px header with an info-glyph tooltip. |
| C14 | Status bar is the short product line (state dot, Engine ready/No engine, last error, preview fps, Diagnostics button); the detail run-on is a single eliding line with a full tooltip, only when diagnostics is on (`--verify` forces it; View → Diagnostics overlay / Ctrl+Shift+D toggles). Toast moved to top-centre: 420 px, 44 px, 3 px status edge, icon, two lines, close button; errors persist, successes dismiss at 4 s. |
| C15 | Every string in the table is gone from a normal run: engine version/scene count (tooltip), fps chip, Child HWND toggle (View), 4 HZ, "3 CH · 38 HZ" ("3 channels"), "FFI ready", config/ABI chips (Settings header keeps its metadata for now — see §9.2), collection/kind/id footers, outputs run-on, stats sampling line (verify only), ENGINE SHARED TEXTURE, Qt shell slice, per-source paragraph, Qt/D3D/theme/window size (diagnostics). |

### 9.2 Not done in this pass (Phase 2 items)

- **C11 Settings**: header subtitle/`config 0x…` chip, the 138 px bordered rail, the fixed 375 px body, the 124 px footer, stock checkboxes/combos/`FerrousCheck`/`FerrousField`. Only the tokens, spacing, `modalFill` and button states reached it.
- **C13 dialogs**: only the opaque `modalFill` surface; no shared `FerrousDialog`, no scrim on Rename, no 56 px headers/footers.
- **C12 remainder**: Performance stage rows still use full-width share bars and the 104 px chart has no plot padding/baseline.
- **C05 detail tooltip**: the `⋯` → Details tooltip for collection/bytes paths was dropped rather than reimplemented.
- **C02 remainder**: `FerrousChip`, `FerrousField`, `FerrousCheck` and the checkbox/field restyle are not in this pass.
- A genuinely empty **Scenes** panel needs an engine-off run (the verify fixture always has scenes); the empty **Sources** state is captured instead.

### 9.3 Measured before → after

| Metric | Before | After |
|---|---|---|
| Smallest `font.pixelSize` | 7 px | 9 px (`fontMicro`) |
| Distinct pixel sizes | 11 (7, 8, 9, 10, 11, 12, 13, 14, 16, 17, 26) | 6 used (9, 10, 11, 12, 13, 16); 22 declared for a future hero |
| Literal `font.pixelSize: N` | 580 | **0** (0 fractional) |
| Distinct layout `spacing:` values | 13 (0–18) | 7 (0, space1–space5, one computed gap) |
| In-panel dock header | 12 px pad + 24 px eyebrow row + 8 px gap = **44 px** below the KDDW bar, with the title repeated | **36 px**: 28 px rail + 8 px body inset, one title |
| Mixer M/S/MON row | 22+20+40 + 3×2 = **88 px inside an 84 px strip** (MON elided) | 24+24+40 + 2×2 = **92 px inside 92 px** (no elide) |
| Mixer strip label width | 82 − dot/gap ≈ 62 px available, uppercase → "DESKTOP AUD…" | 92 − dot/gap ≈ 76 px, engine casing → "Desktop Audio" |
| Status bar (1440) | 13 text items + 4 rules + Re-scan, 7 hard width clamps, last item clipped | product line: 5 items, 2 clamps, no clipping at 1100 px; diagnostics detail is one elided line + tooltip |

### 9.4 Evidence

- `--verify` and `--verify-restore` both exit 0, with zero QML warnings/errors in the logs (grep for
  `qrc:/qt/qml`, `TypeError`, `ReferenceError`, `is not a type`, `Cannot assign` → 0);
  `cargo`/CMake was not touched beyond `ui-qt`, and the Qt build is `/W4 /WX` clean.
- Snapshots: `pwsh -File tools\ui-snapshot.ps1 -Label ui-before -From ui-qt\build\verify` before the
  change and `-Label ui-after` after; diff in `target\ui-snapshots\diff-ui-before-ui-after\`.
  `pairs: 161 (colour 3, identical 1, layout 149, missing/extra 8)`: 149 `layout` + 3 `colour` are
  the intended redesign (the same docks, re-typed/re-spaced), 1 is identical, and the 8
  missing/extra pairs are 6 **new** evidence screenshots (`121`–`126`) plus `20-bad-restore-*`,
  which only `--verify-bad` writes and which was not part of this pass's required runs.
- New screenshots added by this pass: `121/122/123-product-status-{graphite,glass,broadcast}.png`
  (diagnostics off, demo fixtures hidden) and `124/125/126-empty-sources-{graphite,glass,broadcast}.png`.
- Per-screen verdicts for the screens this pass intended to change (all `layout`, i.e. geometry and
  type moved as designed, with palette changes where the theme tokens changed):
  `01-default-texture` 48.4 %, `21-scenes-populated` 45.2 %, `22-source-selected` 45.6 %,
  `53-controls-panel` 41.4 %, `54-mixer-panel` 41.4 %, `61-settings-graphite` 52.4 %,
  `69-stats-graphite` 19.2 %, `71-performance-graphite` 30.5 %, `101-a11y-toolbar-focus-graphite`
  36.7 %, `107-a11y-scene-row-graphite` 21.9 %.
- Screenshot matrix covered here: main window `121/122/123` (three themes) + `04/05`;
  Settings `61/62/63`; Mixer `54` (Graphite), `56` (Glass), `91/92/93` (solo, three themes);
  Stats `69/72/74` and Performance `71/73/75`; empty Sources `124/125/126`; toolbar focus
  `101/103/105`; dock rail in every one of those (the KDDW title is the only title, and the rail's
  `⋯` menu carries Float/Close).

---

## 10. Phase 2 implementation status (2026-12-04, second pass)

Implemented on `ui/modern-shell` on top of `b47f2af`. Scope stayed `ui-qt/**` plus this status
section; `crates/**`, `tools/**`, `installer/**` and the other docs were not edited.

### 10.1 Scene transition picker (Task A)

The engine already plays `SceneCollection.transition` (Fade / 300 ms by default) and the live scene's
`Scene.transition` override (`crates/ferrous-core/src/scene.rs`). `ferrous-render/src/transitions.rs`
implements **all eight** `TransitionKind`s: `cut`, `fade`, `fade_to_color`, `swipe`, `slide`,
`stinger`, `track matte`, `luma wipe`. The UI therefore offers all eight, with exactly the parameters
each kind needs (colour for fade-to-colour; direction for swipe/slide; video + cut point for stinger;
video + layout + invert for matte; wipe/image/softness/invert for luma). Nothing slide/stinger is
listed that the renderer does not implement.

- New `TransitionEditor.qml`: the picker, kind-specific rows, duration (0–5000 ms), `Use collection
  default` mode, and the JSON read/write helpers. New `SceneTransitionDialog.qml`: the per-scene
  override dialog.
- **Where it lives.** The transition is part of the **scene collection**, not of
  `ferrous.config.schema/1`; adding a schema field would have required
  `crates/ferrous-config-ffi`, which is outside this pass. Settings → **Video** therefore gets a
  "Scene transitions" card at the top of the tab, and it writes through
  `engineBridge.setCollectionJson()` — the same collection apply path Scenes/Sources use, persisted
  by `ProfileStore::noteCollectionChanged` (2 s debounce). The card applies immediately and says so;
  the Settings footer's Apply still owns the config document.
- **Per scene.** Right-click a scene row → "Scene transition…" (the new scene context menu also
  carries Rename and Remove). The dialog starts on the collection default; unticking
  "Use collection default" reveals the picker; ticking it writes no `transition` key, which is
  exactly how the engine models "no override".
- **Verified** through the real apply path in `--verify`:
  - collection `fade/300` → write `fade/450` → re-read `{"kind":{"kind":"fade"},"duration_ms":450}`
    (`[verify] transition collection persisted`);
  - per-scene write → re-read `{"kind":{"kind":"swipe","direction":"Left"},"duration_ms":200}` while
    the default stayed `fade/450` (the override wins);
  - "Use collection default" → the scene has no `transition` key again
    (`[verify] transition scene cleared: true | keys: name,items`);
  - the saved evidence profile on disk ends with `collection.transition = fade/450` and no scene
    override, matching the clear step.

### 10.2 C11 Settings

- Rail: 148 px, 36 px rows, **no borders**, 12 px labels; selected = 8 % accent fill + 2 px left
  accent bar; hover = 8 % white; keyboard focus = 2 px `text` ring **inside** the row. `PageTab`
  semantics (`Accessible.role`, `Accessible.selected`) and the `--verify` `focusRailButton()` entry
  point are unchanged. The schema/ABI chip became an info-glyph tooltip in the header; the
  "Generated from …" line is gone (subtitle is "Changes apply live.").
- Body: `Layout.fillHeight` replaces the fixed 375 px; dialog is 760×620 (clamped, min 560×480).
- Form: `SettingsField` keeps its schema logic; the label column is 200 px at 12 px, fields are 28 px,
  help is 10/14, section headers are 12/600 with a full-width rule, and rows have a 1 px rule.
- New `FerrousCheck.qml` (18 px rounded box, accent fill + `accentInk` check, 2 px focus ring),
  `FerrousField.qml` (28 px text field) and `FerrousCombo.qml` (same surface, tokenised popup).
  They replace every stock checkbox/combo/text field in Settings (including the Remote control
  card) and the transition picker.
- Footer: one 56 px bar with the error summary (clickable paths) + Restore defaults / Revert / Apply;
  the "Classic app" migration row and the preset bar moved to the **Advanced** tab (one row each),
  so the three-line explainer is gone.

### 10.3 C13 dialogs

New `FerrousDialog.qml`: opaque `modalFill`, `radiusPanel`, 1 px border, a stacked-quad shadow (no
blur pass), `Theme.scrim` via `Overlay.modal`, 56 px header (16/600 title + 11/16 subtitle + action
slot), 56 px footer (1 px rule, status/secondary left, actions right), Escape closes, Return accepts,
and a `FocusScope` body so Tab cycles inside the dialog. Applied to:

| Dialog | Header | Footer |
|---|---|---|
| Settings | title/subtitle + schema tooltip + close | error summary + Restore/Revert/Apply |
| Rename | title "Rename scene/source" + hint as a 10 px description | Cancel / Rename (field = FerrousField) |
| Pre-flight | verdict pill + Close (ABI chip removed) | Re-run / Close |
| Diagnostics | Close (ABI chip removed) | status line + Refresh/Show in folder/Save bundle |
| OBS import | Close (ABI chip removed) | status + Clear preview / Import collection |
| Setup | Close (ABI chip removed) | status + Apply / Discard |
| First-run | Close (chip removed) | status + Skip / Import / Close; checkboxes are `FerrousCheck` |

`FiltersPanel` is a **dock**, not a dialog; it was not wrapped in `FerrousDialog` (it already has the
Phase-1 rail and tokenised type). Its stock combo/fields are the remaining C02/C11-style cleanup.

### 10.4 C12 remainder

Performance: the chart now has 12 px plot padding, a 1 px baseline, 12 px inset axis labels (9 px
tokens), and no 8 px canvas font. Stage rows are 22 px: label 11, value mono 11 right-aligned in a
96 px column, share bar 48×4 **after** the value (no full-width accent underline). Top-stage rows use
the same 22 px/96 px grid.

### 10.5 Evidence

- `--verify` exit 0, `--verify-restore` exit 0 (`[verify-restore] status: restored layout v258`,
  `open: 9 floating: 0 tabbed: 4`).
- Zero QML warnings/errors in the evidence logs (grep for `\.qml:[0-9]+:`, `TypeError`,
  `ReferenceError`, `Cannot assign`, `is not a type`, `SyntaxError` → 0). The build is `/W4 /WX`
  clean and the token lint reports 0 fractional `font.pixelSize`.
- New evidence screenshots: `261/262/263-settings-video-*`, `264/265/266-scene-transition-*`,
  `267/268/269-rename-*`, `270-settings-advanced-graphite`; the existing per-theme sets were
  regenerated (`57–60` Setup, `61–63` Settings, `71/73/75` Performance, `76–78` OBS import,
  `79–81` Pre-flight, `82–84` Diagnostics, `97–99` migration).
- Snapshots: `-Label phase2-before` (159 images, before edits) and `-Label phase2-after`
  (169 images). Diff `target/ui-snapshots/diff-phase2-before-phase2-after/`:
  `pairs: 169 (colour 30, identical 1, layout 128, missing/extra 10)`. The 10 missing/extra are the
  10 new screenshots above. Per-screen verdicts for the screens this pass intends to change (all
  `layout` except one; the percentages include the new scrim covering the workspace and the larger
  dialog): rename `23` 92.1 %, Settings `61/62/63` 79.0/79.6/79.1 %, Performance `71/73/75`
  12.7/12.7/12.6 %, OBS `76/77/78` 57.2/68.1/58.3 %, Pre-flight `79/80/81` 93.2/99.5/93.6 %,
  Diagnostics `82/83/84` 96.2/99.8 (`colour`)/96.3 %, migration `97/98/99` 93.4/99.9/93.3 %,
  Setup `57–60` 99.0/96.9/99.3/90.1 %.
- Caveat: the evidence fixture is not seeded. The before set was captured from the previous pass's
  `build/verify/profile` (5 scenes, 6 sources at Settings time); the after run starts from the
  profile that the previous run saved (3 scenes). Screens that show the workspace therefore differ
  for fixture reasons as well as design reasons (`01/53/54/107` ≈ 30 %; `69` is `colour` 0.36 %),
  so the per-screen review of the new captures is the authoritative evidence, not the percentage.
- One early evidence run was launched with a mis-quoted absolute `--verify-dir` (the path contains
  spaces); it wrote 158 PNGs and its profile into `D:\Kelbo`. Those PNGs were deleted and the run was
  repeated with a relative `--verify-dir ui-qt\build\verify`. No repository file was affected; the
  app did write its usual verify profile/config under `D:\Kelbo\profile` and `D:\Kelbo\config`,
  which is outside the tree.

---

## 11. Phase 3 implementation status (accessibility and DPI, 2026-12-04)

Scope: `ui-qt/**` and docs. `crates/**`, `app/`, `tools/**` and `installer/**` were not touched.
The lane branch is `feat/a11y-dpi` on top of `ba002b9`; `Main.qml` gained **one** contiguous block
(verify cases 330-348, inserted immediately before the existing `case 311:` quit case) and nothing
else outside the task's own components.

### 11.1 New measurement tools (so the claims are checkable, not reasoned)

- **`ui-qt/a11yprobe.{h,cpp}`** (registered as the `a11yProbe` context property). Two things QML
  cannot ask: `focusOrder()` walks `QQuickItem::nextItemInFocusChain()` — the chain Tab uses — and
  reports each stop's `QAccessible` role and name (the object NVDA would see); `sendKey()` /
  `sendTab()` / `sendEscape()` / `sendReturn()` / `sendPageDown()` post real `QKeyEvent`s to the root
  window so Escape, Return and Page Down travel the shipping path (`QQuickWindow` → active focus item
  → popup/control) instead of calling a handler directly. `unnamedStops()` is the accessible-name
  audit: an empty name is exactly what NVDA announces as a bare "button".
- **`docklayoutcontroller.cpp`**: `clampFloatingToScreens()` + `floatingBoundsReport()`. A layout
  saved on a bigger monitor used to restore a floating dock partly or wholly off the work area; the
  clamp runs after a successful restore and after `floatPanel()`, shrinks a rect that is larger than
  the screen and moves it inside with an 8 px margin.
- **Reduced motion from the OS**: `main.cpp` reads `SPI_GETCLIENTAREAANIMATION` once and seeds
  `Theme.reduceMotion`; `Theme.animMs` is 0 when it is on, and the four literal-duration animations
  (empty-state spinner, setup progress shine, soundboard ripple and scale) are gated. A 0 ms
  `Behavior` still applies its final value, so no geometry changes.

### 11.2 Landed

| Item | What changed |
|---|---|
| Focus order | Every dock panel's scroll area is its own Tab stop (`activeFocusOnTab`) with a name, and moves its own flickable on Page Up/Down/Home/End (Qt does not scroll a wrapped form from the keyboard — measured: the flickable held focus and Page Down left `contentY` at 0). Toolbar → docks (Scenes, Sources, Preview, Controls, Properties tabs, Mixer, Stats, Link, …) → status bar is the chain; no panel claims focus at construction. |
| Focus rings | Already on `FerrousButton` from Phase 1; now also on `FerrousField`, `FerrousCombo`, `FerrousCheck`, row delegates and the mixer fader. Proved 2 px in all three themes with a screenshot each. |
| Dialogs | `FerrousDialog`'s content carries `Accessible.role: Dialog` + the title + "Press Escape to close, Return to accept". Escape closes all seven dialogs (policy audited, then a real Escape key each); Return accepts (rename with the same name, so the collection is unchanged). 40 Tabs with Settings modal stay inside it. |
| Accessible names | Icon buttons and rails already had them; this pass added the preview stage (`Graphic`, "Program preview", live/fps/scene in the description), the status bar (`StatusBar` + a spoken product line), the status fps ("Preview 60 frames per second"), the preview footer ("Output resolution 1920 by 1080", "Target 60 frames per second", "Compositor … fps"), every mixer channel (grouping + muted/solo/volume dB/integrated LUFS/peak bucket), both meters, every fader (master, per channel, transform, VST3 param), the `SettingsDragSpin` value, the Settings search/port/password/preset fields, Controls' server/key fields, the filter-chain move/remove buttons and the schema-default reset. **Measured: 140 Tab stops, 0 unnamed.** |
| Units | dB, LUFS, fps, px/% now travel in `Accessible.description`/`name` for the controls that show only a number. |
| 24 px hit targets | Status bar Re-scan/Diagnostics, mixer Refresh/System default, Stats All/None, filter move/remove/reset, mixer M/S/MON keys, transform and VST3 sliders. The only sub-24 dimension left is inside `SourceRow`/`SceneRow` chips, which are not interactive. |
| Small screens | 125 % on 1366×768 (1092×614): the whole shell fits and Settings/Pre-flight fit and scroll. 150 % (911×512): the window and every dialog fit; the mixer and master switch to a compact strip (loudness block hidden) so label/fader/dB/M-S-MON stay reachable. The Properties empty-state body and the Performance table still clip at the default split until the splitter is dragged — measured, recorded in `VALIDATION.md` §A and KI-26. |
| Floating docks | `clampFloatingToScreens()` after restore and float; evidence: a 3000×2000 float request grows to 2580×1460 *outside*, one clamp brings it to 2544×1376+8+8 *inside*. |
| Contrast | Graphite `muted` `#8b95a7 → #8f99ab` (was 4.38 on a selected row, 4.39 on hover; now 4.60 / 4.62). `RESTART`/`KEY` badges and the hotkey "listening" field print `text` instead of accent-on-accentSoft (Glass 4.21 / Broadcast 3.76). The `LIVE` pill's 9 px label is `text` with the red dot and 18 % fill carrying the tally (red on red was 3.67). Selected/hover rows in the menu and pickers use the highlight text colour (muted on `accentSoft` over a surface was 4.04). 87 required pairs, 0 below 4.5. |
| Integer sizes | 0 literal fractional `font.pixelSize` (lint), and the 8 px badges that were left (`SourceRow` kind/state, `AddSourceMenu` state, `SourceEditor` TEST) are `fontMicro` 9. |

### 11.3 Verify cases and evidence

Cases 330-348 (`--verify`; on this lane run them with `--verify --verify-from 330` — the block sits
immediately before the single `Qt.quit()` case, which is still case 311 here, and the last case jumps
back to it so the run exits through that one quit. In the merged tree the block follows the OBS plugin
UI cases and the merger should repoint that jump at their quit case). New screenshots:
`340/341/342-a11y-focus-ring-{graphite,glass,broadcast}.png`,
`343-a11y-125pct-1366x768.png`, `344-a11y-settings-125pct.png`,
`345-a11y-preflight-125pct.png`, `346-a11y-150pct-1366x768.png`, `347-a11y-restored.png`.

Measured lines from the run (`[verify] a11y ...`): contrast pairs 87 / below 4.5 **0**; focus chain
**140 stops, 0 unnamed**; tab walk 15/15 named; ring width **2 px** in all three themes; all seven
Escape policies true and all seven dialogs closed by a real Escape; Return closed Rename with the
scene unchanged; focus trap **0 of 40** outside; Page Down/Up `contentY 0 → 136 → 0`; 125 % Settings
760×566 and Pre-flight 900×566 inside 1092×614; 150 % window 911×512; float grown outside → clamped
inside; `--verify` exit 0 with zero QML warnings and the fractional-pixel lint at 0.

### 11.4 Not done / needs the owner

NVDA itself, mixed DPI across two monitors, a 4K panel at 100 % and Windows high-contrast themes
cannot be exercised here; the 12-step owner checklist is `docs/VALIDATION.md` §D. KDDW's title-bar
buttons remain mouse-only (Ctrl+W/Ctrl+Shift+W and the rail `⋯` are the keyboard path) — unchanged
from Phase 1 and still KI-26.



### 10.6 Component migration status (2026-12-04)

Every stock `ComboBox`, `TextField`, `TextArea`, `CheckBox` and `Slider` outside the shared `Ferrous*`
components has been replaced; the site-by-site list is `docs/UI-COMPONENT-INVENTORY.md` (70 sites at
base, 0 after). The shared components grew once, not per panel: `FerrousField`/`FerrousCombo` gained
`invalid`, `compact`, `fill`, `bare`/`placeholder`; `FerrousCheck` gained `invalid` and a pressed fill;
`FerrousSlider` and `FerrousArea` are new. Verify cases 349-381 (`mig-NN-*`) assert `stock == 0` per panel
and for the whole shell. Known token gaps: no container-dependent field fill token, no non-grid margin
token (6/5/3/7/10/14/20 remain), `pixelSize` 8 is outside the ramp, no translucent overlay field token.

---

## 12 · Decisions of record (2026-12-04, night pass)

Calls made while the mockups, build lanes and a11y pass converged. Where this conflicts with earlier text,
this wins; nothing above is deleted or renumbered. The kit is now **24 parts** (was 21), adding the source
menu, preview menu and direct manipulation. Status: **decided** (call made, not in the tree),
**implemented** (in the tree, verified), **mockup-only** (drawn, no code).

1. **Canvas model — option A.** One scene collection; a source keeps one capture and gains a per-canvas
   placement, visibility flag and scene tag (H / V / BOTH). The switch filters the same lists, not a second
   project. Tags are deferred: the collection has no scene-level canvas field, so `BOTH` would be invented
   and only `V` is derivable. Two collections are rejected: every capture and audio source would duplicate,
   the state to sync doubles, and GPU cost doubles for the same picture. `ui-vertical-workspace.html`;
   status: **mockup-only** — the model is not in the engine.

2. **Properties and Filters are dialogs.** Both open from the source context menu (right-click selects
   first, then opens) and from a double-click; the freed column goes to the preview. Each is about one
   selected source, so a permanent dock costs a column for a sometimes action — OBS made the same call. The
   precondition is the source context menu, which does not exist: no `SourceContextMenu.qml`, and the
   per-row menus are not the shared app-wide menu in `ui-kit.html`. `docs/wip/dialogs/` holds both,
   unregistered. Status: **decided**.

3. **Direct manipulation on both canvases.** Move, eight scale handles, Alt-crop, rotate dot, arrow nudge;
   the vertical canvas also snaps to the TikTok trim bands (plus edges, centre, items; Alt disables). Both
   canvases behave identically and the canvas clips rather than refusing. Crop, rotate and flip are modelled
   in `Transform` but unexposed in the Qt UI; flip has no model field. `ui-kit.html`,
   `ui-vertical-workspace.html` §3–4. Status: **mockup-only**.

4. **Tally keys, never switches, for outputs.** A switch is only for an immediate preference. Record red,
   replay `accent`, camera `accent2`. The kit draws the camera cyan, but `Theme.qml` has no cyan token and
   hard-coding one breaks the three shells, so the key uses the palette's second accent (violet / teal /
   orange). Open gap: a real cyan reporting token. `ui-switches.html`; status: **implemented** in the
   Controls drop-in (`w3d`), not merged.

5. **Invalid is amber; red stays on-air only.** Reverses the kit's earlier red invalid field (`.num.inv`).
   One colour, one meaning: red is LIVE / REC / Stop and destructive actions; anything needing a decision is
   amber. At merge `FerrousField` / `FerrousCombo` go from `Theme.live` to `Theme.warn` (follow-ups in the
   w1a notes). Status: **decided** — the drop-ins still draw red.

6. **Focus ring colour - decided.** Two rules disagreed: the kit said 2 px accent while the shipped tree
   drew 2 px text, and on Broadcast `accent` **is** the tally red (measured ΔE76 23.2 from `live`, i.e.
   the same red). The ring is now `Theme.focusRing`: accent in Graphite and Studio Glass, text in
   Broadcast and high contrast, 2 px wide and 2 px outboard, driven only by `visualFocus`. Blends of the
   accent toward white stay at ΔE 11-45, so a computed colour could not fix it; the conditional is the
   honest answer. `docs/wip/focus/Decision.md` holds the 12-row measurement table. Status: **decided,
   patch authored** (also adds `FerrousButton.focusRingWidth`, which `Toolbar.themeButtonRingWidth()`
   must read or verify cases 340-342 fail).
   for the focus lane. Status: **open**.

7. **Icon set: 40 SVGs, tinted at build time.** 40 base glyphs, 24 viewBox, 1.7 stroke; 12 palette colours
   generated at configure time into 480 variants, compiled as qrc. Measured: Qt 6.8 cannot tint
   `currentColor` at runtime without a shader or `MultiEffect` pass, which `GPU-BUDGET.md` rejects;
   `Qt5Compat` is absent. The generator fails configure loudly rather than shipping black icons.
   `docs/wip/icons-build`; status: **decided**, build prepared, not applied.

8. **9 px floor, and the app ignores OS text scaling.** Every mockup is checked at 9 px (computed, including
   `font:` shorthand). But the shell pins its font at 12 px and its ramp to integers, so Windows text size
   at 125 / 150 % enlarges nothing — `A11Y-GAPS.md` §4 rates this a blocker. Status: **implemented in the
   mockups; the scaling gap is open**.

9. **Window minimum.** `Main.qml` floors the window at `max(720, min(1100, desktop - 32))`; on a 1440 panel
   `minimumWidth` is 1100, so 720×520 is unreachable. Evidence covers 1100×700, 1440×860 and 1920×1080;
   720×520 is a synthetic stress capture, not a supported size. Status: **decided**.

10. **Stale docs: KI-03, KI-05, KI-06.** The code contradicts all three: transitions are implemented (eight
    kinds, collection default plus per-scene override, 300 ms fade default), GPU device loss recovers in
    place (compositor rebuild, outputs survive, preview re-opens), and Add Source is catalog-driven (18
    kinds, pick-first editors; Native Plugin Source needs a plugin DLL). `docs/DOC-CONFLICTS.md` holds the
    claims, code citations and corrected one-liners; update it, do not restate it here. Status: **decided**.
