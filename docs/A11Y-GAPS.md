# Accessibility / DPI gap list — Qt shell

Scan of `ui-qt/` (60 QML + `main.cpp`); nothing run or edited. Ratios are WCAG 2.1
over `Theme.qml` (hover = `hoverSurface`, selection = accent 20 % over panel). Items closed
by `docs/A11Y-AUDIT.md` are omitted.

## 1. Accessible names and roles

| file:line | what is wrong | what it should be | severity |
|---|---|---|---|
| `Toolbar.qml:471` | text is `"● Record"` (`"■ Stop"` :469) → read as "black circle Record" | name "Record", glyph ignored | should |
| `SourceRow.qml:144`, `:199` | group chevron and eye toggles unnamed (glyph at :141 ignored); the only name is on decorative `Text` :195 | names + roles on both click targets | should |
| `PadEditor.qml:354` | volume slider unnamed; "Volume" (:349) is a sibling | Slider + name + value, per `TransformRow.qml:116-120` | should |
| `PadEditor.qml:269` | slot combo (retrigger :332) unnamed | name from the :263 label | should |
| `FilterParamRow.qml:290` | R/G/B `bare` fields, empty placeholder → `FerrousField.qml:40` names them `""` | "Red"/"Green"/"Blue" | should |
| `StatusBar.qml:62` | name binds to text; nothing announces ready→none, record start/stop or last error | announce on change | should |
| `Toolbar.qml:135` | chip word is bare `Text`; tooltip (:143) is mouse-only | role + description | nice |

## 2. Focus order and keyboard reachability

| file:line | what is wrong | what it should be | severity |
|---|---|---|---|
| `ScenesPanel.qml:269` | reorder only via drag (`SceneRow.qml:92`); `handleListKey` (:46-69) and menu have no move | Ctrl+Up/Down, or Move up/down | blocker |
| `SourcesPanel.qml:300` | same: drag only (`SourceRow.qml:226`), key map (:132-165) has none | Ctrl+Up/Down | blocker |
| `SourceRow.qml:175` | lock toggle mouse-only, no key locks | Ctrl+L on the current row | should |
| `FerrousDialog.qml:63` | `Shortcut Return` fires in multi-line areas (`DiagnosticsDialog.qml:453`, `ObsPropertyForm.qml:503`) → Enter submits, never a newline | scope away from editors | should |
| `SoundboardPad.qml:100` | every pad is a Tab stop; arrows do not move between pads | roving focus, one stop per grid | should |
| `Main.qml:874` | dock maximise stays mouse-only (KDDW title bar) | View-menu item beside Close/Float | nice |

## 3. Contrast

| file:line | what is wrong | what it should be | severity |
|---|---|---|---|
| `SoundboardPad.qml:52`, `:139` | active pad lightens fill 25 % to white, keeps white ink: **2.97** teal, **3.15** amber, **3.59** green, 3.78 orange, 3.79 blue | ink from the active fill | blocker |
| `SoundboardPad.qml:60`, `:151` | second line = 64 % ink over the pad: **2.88** teal, 3.14 amber, 3.55 green, 3.74 orange, 3.86 blue, 4.03 violet, 4.10 purple, 4.81 red (9 px) | full-alpha ink | should |
| `SourceRow.qml:324` | group count `faint #7b8798` on hover `#212733` = **3.64** (9 px); `SceneRow.qml:175` guards this | `muted` while hovered | should |
| `FerrousField.qml:46`, `:53` | resting field nearly invisible: fill `#191e26` on panel `#101318` = **1.11** (1.16 glass), border `#242b36` = **1.31** | 3:1 boundary (1.4.11) | should |
| `FerrousButton.qml:115` | selected border `accentDim` = **2.30** / **2.18** / **1.76**, `accentSoft` fill 1.44/1.42/1.25 → state rests on DemiBold | 3:1 edge | should |

## 4. DPI / text scaling

| file:line | what is wrong | what it should be | severity |
|---|---|---|---|
| `main.cpp:182` + `Theme.qml:49-56` | font pinned at 12 px, ramp fixed integers → Windows text size 125/150 % never enlarges anything | ramp from font metrics (1.4.4) | blocker |
| `Main.qml:43` | height floor `520` exceeds the **911×512** work area at 150 % on 1366×768 → status bar off-screen (`:47` is fine) | floor from `desktopAvailableHeight` | should |
| `SourceRow.qml:161` | lock icon hand-tuned to 14×14 / 1.4 stroke | `Theme.iconSm` | nice |

## 5. Reduced motion / idle

| file:line | what is wrong | what it should be | severity |
|---|---|---|---|
| `Main.qml:1035` | 1 Hz timer `running: true` all session for fps, with no engine and no readout | run only for diagnostics/bench | should |
| `SourcesPanel.qml:388` | 1 Hz `refreshSourceStates()` for every visible row, forever | pause when idle | nice |
| `SourceEditor.qml:283` | 1 Hz `refreshInfo()` while the dock is visible | same | nice |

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
