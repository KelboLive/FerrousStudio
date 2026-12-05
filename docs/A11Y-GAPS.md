# Accessibility / DPI gap list — Qt shell

Scan of `ui-qt/` (60 QML + `main.cpp`); the scan itself ran nothing. Ratios are WCAG 2.1
over `Theme.qml` (hover = `hoverSurface`, selection = accent 20 % over panel). Items closed
by `docs/A11Y-AUDIT.md` are omitted.

## 1. Accessible names and roles

| file:line | what is wrong | what it should be | severity | status |
|---|---|---|---|---|
| `Toolbar.qml:471` | text is `"● Record"` (`"■ Stop"` :469) → read as "black circle Record" | name "Record", glyph ignored | should | **closed** `f2b16d0` - name "Record" / "Starting recording" / "Stop recording" |
| `SourceRow.qml:144`, `:199` | group chevron and eye toggles unnamed (glyph at :141 ignored); the only name is on decorative `Text` :195 | names + roles on both click targets | should | **closed** `f2b16d0` - Button names on both targets, glyph ignored |
| `PadEditor.qml:354` | volume slider unnamed; "Volume" (:349) is a sibling | Slider + name + value, per `TransformRow.qml:116-120` | should | **closed** `f2b16d0` - Slider "Volume" + live dB description |
| `PadEditor.qml:269` | slot combo (retrigger :332) unnamed | name from the :263 label | should | **closed** `f2b16d0` - "Sound slot" / "Pressed again" |
| `FilterParamRow.qml:290` | R/G/B `bare` fields, empty placeholder → `FerrousField.qml:40` names them `""` | "Red"/"Green"/"Blue" | should | **closed** `f2b16d0` - "Red" / "Green" / "Blue" |
| `StatusBar.qml:62` | name binds to text; nothing announces ready→none, record start/stop or last error | announce on change | should | **closed** `f2b16d0` - one status line, `Accessible.announce` on change, no timer |
| `Toolbar.qml:135` | chip word is bare `Text`; tooltip (:143) is mouse-only | role + description | nice | **closed** `f2b16d0` - StaticText + tooltip as description |

## 2. Focus order and keyboard reachability

| file:line | what is wrong | what it should be | severity | status |
|---|---|---|---|---|
| `ScenesPanel.qml:269` | reorder only via drag (`SceneRow.qml:92`); `handleListKey` (:46-69) and menu have no move | Ctrl+Up/Down, or Move up/down | blocker | **closed** `6703854` - Ctrl+Up/Down + Move up/down in the menu; announces the new position |
| `SourcesPanel.qml:300` | same: drag only (`SourceRow.qml:226`), key map (:132-165) has none | Ctrl+Up/Down | blocker | **closed** `6703854` - Ctrl+Up/Down among siblings + menu; locked/first/last refusals spoken and shown inline |
| `SourceRow.qml:175` | lock toggle mouse-only, no key locks | Ctrl+L on the current row | should | **closed** `6703854` - Ctrl+L on the current source |
| `FerrousDialog.qml:63` | `Shortcut Return` fires in multi-line areas (`DiagnosticsDialog.qml:453`, `ObsPropertyForm.qml:503`) → Enter submits, never a newline | scope away from editors | should | **closed** `74a23a5` - Return no longer accepts while a TextArea/TextEdit has focus |
| `SoundboardPad.qml:100` | every pad is a Tab stop; arrows do not move between pads | roving focus, one stop per grid | should | **closed** `74a23a5` - one Tab stop, arrows/Home/End move between pads (checked offscreen on the real pad) |
| `Main.qml:874` | dock maximise stays mouse-only (KDDW title bar) | View-menu item beside Close/Float | nice | **open** (nice) - needs a KDDW floating-window maximise call in `docklayoutcontroller` that cannot be built or tried here |

## 3. Contrast

| file:line | what is wrong | what it should be | severity | status |
|---|---|---|---|---|
| `SoundboardPad.qml:52`, `:139` | active pad lightens fill 25 % to white, keeps white ink: **2.97** teal, **3.15** amber, **3.59** green, 3.78 orange, 3.79 blue | ink from the active fill | blocker | **closed** `707fc32` - worst label 2.97 -> 7.07 (active teal); 33 of 108 pad pairs failing -> 0, min after 4.52 |
| `SoundboardPad.qml:60`, `:151` | second line = 64 % ink over the pad: **2.88** teal, 3.14 amber, 3.55 green, 3.74 orange, 3.86 blue, 4.03 violet, 4.10 purple, 4.81 red (9 px) | full-alpha ink | should | **closed** `707fc32` - second line: 96 of 108 failing -> 0, min after 4.52 (was 2.09) |
| `SourceRow.qml:324` | group count `faint #7b8798` on hover `#212733` = **3.64** (9 px); `SceneRow.qml:175` guards this | `muted` while hovered | should | **closed** `707fc32` - muted while hovered/selected: 3.64 / 3.63 / 3.85 -> 4.62 / 5.58 / 4.83 |
| `FerrousField.qml:46`, `:53` | resting field nearly invisible: fill `#191e26` on panel `#101318` = **1.11** (1.16 glass), border `#242b36` = **1.31** | 3:1 boundary (1.4.11) | should | **closed** `707fc32` - edge on panel 1.31 / 1.38 / 1.35 -> 3.37 / 3.93 / 3.55 (Graphite / Glass / Broadcast); combo too |
| `FerrousButton.qml:115` | selected border `accentDim` = **2.30** / **2.18** / **1.76**, `accentSoft` fill 1.44/1.42/1.25 → state rests on DemiBold | 3:1 edge | should | **closed** `707fc32` - selected edge on panel 2.32 / 2.23 / 1.80 -> 4.76 / 4.41 / 3.36 |

## 4. DPI / text scaling

| file:line | what is wrong | what it should be | severity | status |
|---|---|---|---|---|
| `main.cpp:182` + `Theme.qml:49-56` | font pinned at 12 px, ramp fixed integers → Windows text size 125/150 % never enlarges anything | ramp from font metrics (1.4.4) | blocker | **closed** `dd8a378` - Windows text size drives an integer ramp + metrics, live; 100 % tokens unchanged (checked) |
| `Main.qml:43` | height floor `520` exceeds the **911×512** work area at 150 % on 1366×768 → status bar off-screen (`:47` is fine) | floor from `desktopAvailableHeight` | should | **closed** in `main-qml.patch` (not applied by this lane) - floor held 16 px inside the work area; 911x512 at 150 % -> 895x496 |
| `SourceRow.qml:161` | lock icon hand-tuned to 14×14 / 1.4 stroke | `Theme.iconSm` | nice | **closed** `dd8a378` - the 14 px glyph scales with the text size (kept at 14 at 100 %, not changed to iconSm = 12) |

## 5. Reduced motion / idle

| file:line | what is wrong | what it should be | severity | status |
|---|---|---|---|---|
| `Main.qml:1035` | 1 Hz timer `running: true` all session for fps, with no engine and no readout | run only for diagnostics/bench | should | **closed** in `main-qml.patch` - fps timer runs for verify/bench, or engine ready and window active |
| `SourcesPanel.qml:388` | 1 Hz `refreshSourceStates()` for every visible row, forever | pause when idle | nice | **closed** `d890e87` - requires the app to be the active window and at least one row |
| `SourceEditor.qml:283` | 1 Hz `refreshInfo()` while the dock is visible | same | nice | **closed** `d890e87` - requires the app to be the active window |

## Top 10 — what a keyboard-only or screen-reader user hits first

1. Scene reorder drag-only — `ScenesPanel.qml:269`.
2. Source reorder drag-only — `SourcesPanel.qml:300`.
3. Text size ignored — `main.cpp:182`.
4. 150 % window taller than the work area — `Main.qml:43`.
5. Active pad label 2.97:1 — `SoundboardPad.qml:52`.
6. Pad second line 2.88:1 — `SoundboardPad.qml:60`.
7. Source lock unreachable — `SourceRow.qml:175`.
8. Eye/group toggles unnamed — `SourceRow.qml:144`, `:199`.
9. Unnamed slider, combos, R/G/B — `PadEditor.qml:354`, `:269`, `FilterParamRow.qml:290`.
10. Return steals Enter from editors — `FerrousDialog.qml:63`.

## What is already good

- **Focus is drawn, layout never moves**: `FerrousButton.qml:106-119`, `FerrousField.qml:48-53`,
  `FerrousCombo.qml:70-73`, `FerrousCheck.qml:50-58`, `FerrousSlider.qml:66-74`,
  `FerrousSegmented.qml:78`, `SceneRow.qml:49`.
- **Lists are keyboard surfaces** (arrows/Home/End/F2/Delete/Space, `SourcesPanel.qml:132-165`);
  dialogs Escape/Return (`FerrousDialog.qml:58-67`).
- **Names on the hard cases**: `SceneRow.qml:30-33`, `ChannelStrip.qml:64`, `:159-161`,
  `SoundboardPad.qml:297-305`, `MixerPanel.qml:629-633`, `FerrousDialog.qml:107-109`,
  `SourcesPanel.qml:625` (AlertMessage).
- **Reduced motion** from the OS switch (`main.cpp:108-113` → `Theme.qml:403-405`); all three
  infinite loops gate on it (`SoundboardPad.qml:222`, `FerrousEmptyState.qml:77`).
- **DPI hygiene**: `PassThrough` rounding (`main.cpp:126`), no `devicePixelRatio` arithmetic,
  no fractional `pixelSize`, the one `Image` sets `sourceSize` (`icons/Icon.qml:80-85`).
- **Harness**: contrast sweep (`Main.qml:6100-6186`), 140-stop focus chain with unnamed-stop
  detector (`:6194-6213`), focus trap (`:6316-6336`), per-dialog Escape, 125/150 % cases.

## Status (a11y/pass, 2026-12-05)

Every row above carries a status; none was deleted. Commits on `a11y/pass`: `6703854` reorder keys,
`f2b16d0` names, `707fc32` contrast, `dd8a378` text scaling, `74a23a5` focus, `d890e87` timer gating.
`Main.qml` hunks (window floor, fps timer, 22 new verify cases 416-437 and the run's single exit moved to
437) are in `docs/wip/a11y/main-qml.patch`, **not applied**.

### Measured ratios (WCAG 2.1; edited `Theme.qml` instantiated under Qt 6.12 QML, offscreen)

| pair | before | after |
|---|---|---|
| active pad label, worst of 108 pad pairs | 2.97 (teal, active) | min 4.52; teal 7.07, amber 6.66 |
| pad second line, worst of 108 | 2.09 (teal, active) | min 4.52 |
| field edge on panel (Graphite / Glass / Broadcast) | 1.31 / 1.38 / 1.35 | 3.37 / 3.93 / 3.55 |
| field edge on surface | 1.17 / 1.41 / 1.22 | 3.03 / 3.58 / 3.21 |
| field hover edge on surface | 1.46 / 2.15 / 1.49 | 4.27 / 5.02 / 4.49 |
| selected button edge on panel | 2.32 / 2.23 / 1.80 | 4.76 / 4.41 / 3.36 |
| selected button edge on surface | 2.30 / 2.18 / 1.76 | 4.44 / 4.00 / 3.12 |
| group count / hidden-source label on hover | 3.64 / 3.63 / 3.85 | 4.62 / 5.58 / 4.83 |
| chat text, 13 px, on the panel | 15.85 / 15.81 / 18.40 | unchanged |
| chat text on a gift row | 11.25 / 11.33 / 14.80 | 15.04 / 14.99 / 17.84 |
| chat text on an error row | 14.48 / 14.41 / 16.76 | 14.84 / 14.78 / 17.19 |

Text scaling at 100 / 125 / 150 / 200 %: `fontBody` 12 / 15 / 18 / 24, `controlMd` 28 / 35 / 42 / 56,
`rowDock` 30 / 38 / 45 / 60; at 100 % every token equals the integer it replaced.

### Found that the doc missed

* `UI-REDESIGN-COVERAGE.md` says the TikTok chat shows "13 px text at 14.5:1". The code drew the message at 11 px
  and the gift and error row washes put it at 11.25 and 14.48:1. Fixed in `707fc32` (13 px, fainter washes, a 2 px
  gift bar so the wash is not the only cue; system lines italic and error lines full ink instead of dimmed).
* `FerrousField` and `FerrousCombo` drew the invalid ring in `Theme.live` (the on-air red); invalid is amber.
  Fixed in `707fc32`. `FerrousCombo` also had the 1.31:1 resting boundary the doc listed only for the field.
* `docs/wip/a11y/a11y.diff` (contrast + names) had never landed and no longer applied; it was rebased into
  `f2b16d0` and `707fc32`.
* The merge `3a1d5d3` lost the opener for case 349 (restored by the scene-groups patch), so case 350 audited a
  dialog nothing had opened.

### What remains, and what was not run

* Not run at all: a Windows build, `--verify-smoke`, `--verify-sizes`, a screen reader. This lane's machine is a
  Linux VM with no Qt headers, MSVC or Windows. Parsed with `qmlformat` 6.12; the Theme tokens, the pad's
  navigation signals and the contrast numbers were exercised under Qt 6.12's QML engine. The C++
  (`textscalebridge.h`, `main.cpp`) is not compiled. The new verify cases (`main-qml.patch`) are untried.
* Text scaling: about 300 fixed `width`/`height` literals in panels are not scaled. Run
  `FERROUS_TEXT_SCALE=150 ferrous_qt.exe --verify-sizes` (and 125, 200) to find what clips at the larger text.
* Whether Windows broadcasts `WM_SETTINGCHANGE` for the Text size slider on every build is unverified; the
  refresh on application activation is the dependable path.
* `Main.qml:874` dock maximise stays open (nice).
