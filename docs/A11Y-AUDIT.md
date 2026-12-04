# Accessibility and DPI audit — Qt shell (`ui-qt/`)

Read-only audit of the Qt 6.8.3 / QML shell on `ui/modern-shell`. No source file was
edited to produce it; every finding names a file, a line and the exact change that
fixes it, plus the case that should verify the fix.

- **Snapshot.** `HEAD 71eb427` plus the working-tree edits present on 2026-12-04
  (`Main.qml`, `SettingsDialog.qml`, `SettingsField.qml`, new `HotkeyListField.qml`).
  Those four files were being edited while this audit ran, so **line numbers drift**.
  Every finding quotes the code, so re-grep the quote if the number no longer lands.
- **What is measured and what is reasoned.** Contrast ratios are computed from the
  actual hex values in `Theme.qml` (WCAG 2.1 relative luminance). Qt behaviour claims
  are read from the Qt 6.8 sources that ship with the app's toolchain
  (`qtdeclarative` 6.8: `qquickabstractbutton.cpp`, `qquicktextfield.cpp`,
  `qquickcombobox.cpp`, `qquickitem.cpp`). Anything that needs a running app or the
  owner's hardware is in [§10 Unvalidated](#10-unvalidated).
- **The app was not run.** No CMake build, no `ferrous_qt.exe`, no NVDA session.
- Out of scope by the task rules: `crates/**`, `tools/**`, `app/**` (the shipping egui
  shell), packaging.

---

## 0. Headline

| # | Finding | Severity |
|---|---|---|
| 1 | `FerrousButton` — the button used by every panel, dialog and the toolbar — draws **no focus indicator at all**. Keyboard focus is invisible everywhere except `SoundboardPad`. | P1 |
| 2 | ~~`ComboBox` is not in the Tab chain~~ — **disproved at runtime**: a plain `ComboBox` reports `activeFocusOnTab = true`, `focusPolicy = 11` (`StrongFocus`) on this Qt 6.8.3. Dropdowns *are* Tab stops; what they lack is a visible focus ring on their custom background. Corrected in §1.3. | P2 |
| 3 | Audio-device switching (`MixerPanel` devices popup) is `TapHandler` rows: no keyboard path at all. | P1 |
| 4 | KDDockWidgets' title-bar buttons are `Rectangle`+`MouseArea`: **a dock cannot be closed, floated or maximised from the keyboard**. | P1 |
| 5 | Scenes/Sources rows are `MouseArea`-only; there is no arrow-key selection and `F2`/`Del` work only if the panel happens to hold focus. | P1 |
| 6 | OBS import wizard: collection and profile choices are `MouseArea`-only, so the wizard cannot be completed with the keyboard. | P1 |
| 7 | `PreviewPanel.qml:175` sets a **fractional `font.pixelSize`** — the documented 6.8.3 silent-failure class. It is the only one in 575 declarations. | P1 |
| 8 | `Theme.faint` fails WCAG AA as body text in **all three** themes (Graphite 2.97/3.30, Glass 4.10, Broadcast 3.11/3.44). It is the **most referenced colour token in the shell** (294 references, vs 147 `muted`, 138 `text`). | P1 |
| 9 | Broadcast accent buttons print **white on `#ff3b30` = 3.55:1**, and every `danger` button prints white on `#e5484d` = 3.91:1. | P1 |
| 10 | Selected buttons print `accent` on `accentSoft`: 4.77 (Graphite), **4.20 (Glass)**, **3.75 (Broadcast)** at 10 px. | P1 |
| 11 | Fixed window/dialog sizes (1100×700 minimum, 940×720 OBS import) **do not fit a 1366×768 laptop at 125 %** (1092×614 logical px). | P1 |

Ten P1 items, thirteen P2, nine P3. The full list with the exact change and verify
case is [§11](#11-prioritised-fix-list).

**Post-audit corrections (verified against this build, not the source reading):** the
`ComboBox` Tab-stop finding (#2) is false — `qml.exe` with Qt 6.8.3 reports
`activeFocusOnTab = true`, `focusPolicy = 11` for an unmodified `ComboBox`, so no
`activeFocusOnTab: true` is needed at any of the 21 sites. The *missing focus ring* part
of that section still stands. The fractional `font.pixelSize` finding (#7) is real but it
is a computed value (`Math.max(20, Math.min(38, width / 18))`), so it does not show up in
a literal grep; the fix is `Math.round(...)`. Findings #1, #8 and #9 were re-checked in the
tree and stand.

---

## 1. Keyboard access

### 1.1 What is already reachable (verified from the Qt 6.8 sources)

Qt Quick Controls 2 decides Tab reachability solely from `QQuickItem::activeFocusOnTab`;
the focus chain only walks items where it is true
(`qquickitem.cpp:2690 — while (skip || !current->activeFocusOnTab() || …)`).
The constructors that set it:

| Type | Sets `activeFocusOnTab(true)` | Evidence |
|---|---|---|
| `Button`, `TabButton`, `CheckBox`, `RadioButton`, `Switch`, `ToolButton` | **yes** | `qquickabstractbutton.cpp`, `QQuickAbstractButtonPrivate::init()` |
| `TextField` / `TextArea` | **yes** | `qquicktextfield.cpp:384` |
| `Slider` | **yes** | `qquickslider.cpp:257` |
| `SpinBox` (content item) | **yes** | `qquickspinbox.cpp:1100` |
| **`ComboBox`** | **no** — `StrongFocus` + `ItemIsFocusScope` only | `qquickcombobox.cpp`, ctor |
| `Rectangle` / `Item` + `MouseArea` / `TapHandler` | n/a | — |

So the plain buttons and fields are Tab stops. The problems are (a) you cannot *see*
where focus is, (b) whole control families are not in the chain at all, and (c) the
Tab **order** does not follow the dock layout (§2).

### 1.2 The focus ring is missing on every button (P1)

`ui-qt/FerrousButton.qml` — the only button component in the shell (toolbar, every
dock, every dialog, the Settings rail, the mixer M/S/MON keys):

```qml
33:        color: {
34:            if (control.accent || control.danger)   // :33-41 content text colour
...
40:            return hover.hovered ? Theme.text : Theme.muted
45:    background: Rectangle {
62:        if (control.selected || control.checked)   // :62-68 background fill
71:        border.color: {                            // :71-77 border
74:            if (control.selected || control.checked || hover.hovered)
75:                return Theme.accent
```

Neither `contentItem.color` nor `background.border.color` reads `control.activeFocus`
or `control.visualFocus`. `SoundboardPad.qml:96-100` is the only control in the tree
that draws focus (`border.width: active ? 2 : (selected || activeFocus ? 1.5 : 1)`), and
it is the model to copy.

**Exact change** — in `FerrousButton.qml`, add a focus ring that is visible on all three
palettes and does not rely on colour alone:

```qml
// contentItem Text, before the elide line:
        color: control.visualFocus && !(control.accent || control.danger) ? Theme.text
             : control.accent || control.danger ? Theme.accentInk
             : control.selected ? Theme.text        // was Theme.accent (fails AA, §4.4)
             : control.checked ? Theme.text
             : hover.hovered ? Theme.text : Theme.muted

// background Rectangle, replace :71-77:
        border.width: control.visualFocus ? 2 : 1
        border.color: {
            if (control.visualFocus)
                return Theme.text            // 15.8:1 on panel, 18.4:1 on Broadcast
            if (control.accent || control.danger)
                return "transparent"
            if (control.selected || control.checked || hover.hovered)
                return Theme.accent
            return Theme.border
        }
```

`visualFocus` (not `activeFocus`) so a mouse click on a dock does not paint a ring on
every button — Qt sets `visualFocus` only for keyboard reasons. The 2 px width is safe
because the background `Rectangle` is anchored to the control, so it cannot change the
item's size.

**Verify case:** press Tab from the toolbar; the focused control must show a 2 px
`Theme.text` ring in Graphite, Studio Glass and Broadcast. Screenshot each.

### 1.3 `ComboBox` focus ring (P2) — the Tab-stop claim was disproved

> **Correction.** The original finding said Qt 6.8 does not set `activeFocusOnTab` on
> `QQuickComboBox` and the dropdowns are skipped by the focus chain. That is wrong for this
> build. A five-line QML probe run with the shipped `qml.exe` prints
> `plainCombo tab=true policy=11` for an unmodified `ComboBox` and the same for `Button`,
> `Slider`, `TextField` and `CheckBox`. `QQuickControl::setFocusPolicy(Qt::StrongFocus)`
> sets `activeFocusOnTab`; `ComboBox` calls it. **Do not add `activeFocusOnTab: true` to the
> 21 sites — it is unnecessary.** What is left of the finding is the *ring*: the custom
> `background` replaces the style's focus decoration, so a focused dropdown looks identical
> to an unfocused one.

Every dropdown in the shell is a QQC2 `ComboBox` and is reachable, but shows no focus:

- `ui-qt/SettingsDialog.qml:1512-1540` (`presetCombo`) — the preset picker.
- `ui-qt/SettingsField.qml:435-471` (`enumCombo`), `:473-503` (`sourceCombo`) — every
  enum and every source-picker field in Settings.
- `ui-qt/ControlsPanel.qml:312-337` (`sessionCombo`) — stream session preset.
- `ui-qt/MultiviewPanel.qml:519, 617, 639, 793` — layout mode, fit, labels, projector target.
- `ui-qt/VerticalPanel.qml:409, 429` — canvas preset and mode.
- `ui-qt/SetupDialog.qml:108` — `component TinyCombo: ComboBox` (one fix covers every use
  in the setup wizard).
- `ui-qt/FiltersPanel.qml:554`, `ui-qt/FilterParamRow.qml:262`, `ui-qt/PadEditor.qml:305, 399`,
  `ui-qt/Vst3Panel.qml:113, 251`, `ui-qt/MultiviewPanel.qml:816`,
  `ui-qt/HotkeyListField.qml:444, 647, 707` — the same pattern.

**Exact change:** add only a focus ring — the custom `background` overrides the style's
focus decoration:

```qml
ComboBox {
    ...
    background: Rectangle {
        border.width: parent.activeFocus ? 2 : 1
        border.color: parent.activeFocus ? Theme.accent : Theme.border
    }
}
```

Prefer a shared `FerrousCombo.qml` wrapper so the change is applied once; there are
21 `ComboBox` instances (`grep -c "^\s*ComboBox\s*{" ui-qt/*.qml`, including three in the
in-flight `HotkeyListField.qml`). Note the
`ControlsPanel.qml:323-328` and `PreviewPanel.qml:242-248` backgrounds currently have
no focus branch at all.

**Verify case:** in Settings → any tab with an enum, Tab from the preceding field must
land on the combo, the ring must show, and Up/Down must change the value without the
popup opening.

### 1.4 Controls with no keyboard path at all (P1/P2)

`MouseArea`/`TapHandler`/`DragHandler`-only interactives, with the line of the handler:

| File:line | Control | Keyboard today | Severity |
|---|---|---|---|
| `MixerPanel.qml:654-657` | output-device rows (`onTapped: mixerBridge.setDevice("desktop", …)`) | none — rows are `Rectangle` delegates in a `ListView` with no `currentIndex` binding and no focus | **P1** |
| `MixerPanel.qml:710-713` | input-device rows | none | **P1** |
| `ObsImportDialog.qml:331-334` | collection list rows | none | **P1** |
| `ObsImportDialog.qml:378-384` | OBS profile list rows | none (`currentIndex` is set, but the `ListView` is never focused and arrows are not wired to `selectedProfile`) | **P1** |
| `SceneRow.qml:122-128` | scene row click/double-click | none (see §1.6) | **P1** |
| `SourceRow.qml:63-67` | source eye/visibility toggle | none; the row has no focusable child | **P1** |
| `SourceRow.qml:144-150` | source row click/double-click | none | **P1** |
| KDDW `TitleBarButton.qml:43-50` | dock close / float / maximise | none (§1.5) | **P1** |
| `ChannelStrip.qml:76-79` | right-click strip menu (tracks, delay) | none — no `Shift+F10`/menu key handler | P2 |
| `SettingsDialog.qml:537-539` | cross-tab search result rows | none — results are skipped by Tab entirely | P2 |
| `SettingsDialog.qml:1444` | error-path chips (`jumpToPath`) | none | P3 |
| `TikTokDock.qml:454-462` | category suggestions | partial: the `categoryField` accepts a typed name | P3 |
| `SettingsDragSpin.qml:210, 228` | `+`/`−` step buttons | covered by `Keys.onUpPressed`/`onDownPressed` on the field (`:176-177`) | P3 |
| `TransformRow.qml:77-95` | value chip drag-to-scrub | covered by the `Slider` at `:99-146` | P3 |
| `VerticalPanel.qml:359-390` | canvas placement drag | covered by the `SettingsDragSpin` x/y rows (`:585-634`) | P3 |
| `FilterParamRow.qml:242`, `PadEditor.qml:522`, `SettingsField.qml:582` | colour swatches | covered by the hex `TextField` beside each | P3 |

**Exact change for the device lists** (`MixerPanel.qml:627-659`, `:683-715`) — make the
`ListView` the keyboard surface rather than the delegate:

```qml
ListView {
    id: outputDeviceList
    focus: true
    activeFocusOnTab: true
    keyNavigationEnabled: true          // arrows move currentIndex
    currentIndex: Math.max(0, model.indexOf(mixerBridge.selectedDesktopDevice))
    function activate(index) {
        if (index >= 0 && index < model.length) {
            currentIndex = index
            mixerBridge.setDevice("desktop", model[index])
        }
    }
    Keys.onReturnPressed: activate(currentIndex)
    Keys.onSpacePressed: activate(currentIndex)
    Accessible.role: Accessible.List
    Accessible.name: "Desktop audio output device"
    delegate: Rectangle {
        ...
        TapHandler { onTapped: { outputDeviceList.currentIndex = index
                                 mixerBridge.setDevice("desktop", modelData) } }
        Rectangle {   // keyboard focus marker
            anchors.fill: parent; radius: Theme.radiusSm
            color: "transparent"
            border.width: ListView.isCurrentItem && outputDeviceList.activeFocus ? 2 : 0
            border.color: Theme.text
        }
    }
}
```

`model.indexOf(...)` is only valid for a JS array; `mixerBridge.outputDevices` is one
(a `QStringList`), so this works — otherwise use `currentIndex: 0`.

**Verify case:** open the Mixer, Tab to the device list, arrow to a device, press Enter;
the bridge log must show `setDevice("desktop", …)`, and with the mouse disconnected
the switch still runs.

### 1.5 Dock chrome is mouse-only (P1)

The KDDW QtQuick frontend is a vendored module staged from `D:/build/kddw`. Its title
bar is a `Rectangle` + `MouseArea`:

`D:\build\kddw\com\kdab\dockwidgets\TitleBarButton.qml:14-50`

```qml
14: Rectangle {
43:     MouseArea {
44:         id: mouseArea
45:         hoverEnabled: true
47:         onClicked: { root.clicked(); }
```

No `activeFocusOnTab`, no `Keys`, no `Accessible.*`, and the icons are 16 px images
with no name. The same file's caller (`TitleBar.qml:72-107`) wires
minimise/float/maximise/close through those buttons only. Consequently: **a keyboard
user can close a dock only via the matching View menu item (which exists,
`Toolbar.qml:319-373`), and cannot float, maximise or focus a dock at all.** Closing via
the View menu returns focus to the View button (a `Menu` restores focus to its opener),
which is defensible; closing via the X takes focus nowhere because the X never had it.

Two changes, both mechanical:

1. **App-side keyboard commands** (no dependency patch). Add to `Main.qml` next to the
   existing shortcuts (`Main.qml:555-573`):

   ```qml
   Shortcut { sequence: "Ctrl+W"; context: Qt.ApplicationShortcut
              onActivated: dockLayout.closeActivePanel() }
   Shortcut { sequence: "Ctrl+Shift+W"; context: Qt.ApplicationShortcut
              onActivated: dockLayout.floatActivePanel() }
   ```

   and implement the two invokables in `docklayoutcontroller.{h,cpp}` over
   `KDDockWidgets::MainWindow`/`DockWidget::close()` / `setFloating(true)` for the
   current dock (KDDW exposes `LayoutSaver`/`MainWindow::currentDockWidget`; the
   adapter already holds the panel ids).

2. **Stage a patched `TitleBarButton.qml`** in the CMake copy step so the native chrome
   is reachable and named (`CMakeLists.txt:252-259` already copies the module; add a
   `copy_if_different` of `ui-qt/kddw-patch/TitleBarButton.qml` after it). A `Rectangle`
   can be a tab stop on its own, so the patch is local:

   ```qml
   Rectangle {                                   // existing root
       property string accessibleName: ""
       activeFocusOnTab: true
       Keys.onReturnPressed: root.clicked()
       Keys.onSpacePressed: root.clicked()
       Accessible.role: Accessible.Button
       Accessible.name: root.accessibleName      // "Close dock", "Float dock", …
       border.width: activeFocus ? 2 : (mouseArea.containsMouse ? 1 : 0)
       border.color: activeFocus ? systemPalette.windowText : systemPalette.dark
   }
   ```

   `TitleBar.qml` then passes the name (`closeButton { accessibleName: qsTr("Close dock") }`),
   so both files need the patch. KDDW is GPL-2.0/3.0 and the app is GPL-3.0, so a
   redistributed patch is licence-clean; keep it in the tree (`ui-qt/kddw-patch/`) and
   record it in `QT-LICENSING.md`'s dependency table. If that is not acceptable, item 1
   alone removes the keyboard block (float/maximise become menu items instead).

**Verify case:** with the pointer off-screen, `Ctrl+W` closes the focused dock and focus
lands on a neighbouring dock's first control; `Ctrl+Shift+W` floats it.

### 1.6 Scenes and Sources lists (P1)

```qml
ui-qt/ScenesPanel.qml:201-211
201:    Keys.onPressed: function (event) {
202:        if (event.key === Qt.Key_F2) { root.beginRenameSelected(); …
211:    focus: true

ui-qt/SourcesPanel.qml:275-285   (same shape)

ui-qt/SceneRow.qml:122-128       MouseArea { … onClicked: row.clicked() }
ui-qt/SourceRow.qml:144-150      MouseArea { … onClicked: row.clicked() }
```

The `Keys` handler sits on the **panel root**, which is a `Rectangle` that sets
`focus: true` once at construction. As soon as the user clicks any other control the
panel loses focus for good — nothing returns it — so F2/Delete silently stop working.
There is no Up/Down selection either: `ListView.currentIndex` is never bound to
`selectedIndex`, and the list has no focus.

**Exact change** (`ScenesPanel.qml`, mirror in `SourcesPanel.qml`):

```qml
ListView {
    id: scenes
    focus: true
    activeFocusOnTab: true
    keyNavigationEnabled: true
    currentIndex: root.selectedIndex
    onCurrentIndexChanged: if (currentIndex >= 0) root.selectScene(currentIndex)
    Keys.onDeletePressed: root.removeSelected()
    Keys.onReturnPressed: root.beginRenameSelected()
    Accessible.role: Accessible.List
    Accessible.name: "Scenes, " + engineBridge.scenes.length + " items"
    ...
}
```

and on the delegate add a focus marker (the row `Rectangle` at `SceneRow.qml:31-40`
already has `border.color: Theme.accentDim`; use
`border.width: row.selected ? 1 : 0` plus `ListView.isCurrentItem && scenes.activeFocus`
for a 2 px `Theme.text` ring). The `MouseArea` stays for the pointer.

Keep the existing root-level `Keys` handler as a fallback but drop `focus: true` from
the two panel roots — right now `ScenesPanel`, `SourcesPanel`, `SoundboardPanel` and
`PreviewPanel` all claim focus at construction, so which one wins depends on load
order (`Main.qml:719-744`), which is not something to rely on.

**Verify case:** click a scene name, Tab to Preview, Tab back; `↓`/`↑` walk the list,
`Enter` opens Rename, `Del` removes — and the same with the Sources dock, including the
eye toggle via a new `Space` handler on the row when `ListView.isCurrentItem`.

### 1.7 OBS import wizard (P1)

`ObsImportDialog.qml:119-135` builds a `ListView` of collections whose only interaction
is `MouseArea { onClicked: obsImportBridge.selectCollection(index) }` (`:331-334`), and
`:349-395` the profile list with `MouseArea` at `:378`. The dialog's Confirm is a
`FerrousButton`, so a keyboard user can reach "Confirm" but can never choose *what* to
confirm.

**Exact change:** give both `ListView`s `focus: true; activeFocusOnTab: true;
keyNavigationEnabled: true`, bind `currentIndex` to `obsDialog.selectedCollection` /
`obsDialog.selectedProfile`, add
`Keys.onReturnPressed: obsImportBridge.selectCollection(currentIndex)` /
`obsDialog.selectedProfile = currentIndex`, and delete the two `MouseArea`s in favour of
a `TapHandler` that also sets `currentIndex`.

**Verify case:** open Import from OBS with the pointer parked, Tab to the collection
list, arrow to the second collection, Enter, then to the profile list and repeat; the
preview counts in the dialog must change.

### 1.8 Dialogs: Esc, Enter, Tab

- **Esc** is correct and complete: every overlay Popup/Dialog sets
  `closePolicy: Popup.CloseOnEscape` — `SettingsDialog.qml:46`, `FirstRunDialog.qml:31`,
  `SetupDialog.qml:30`, `ObsImportDialog.qml:31`, `PreflightDialog.qml:26`,
  `DiagnosticsDialog.qml:27`, `RenameDialog.qml:17`.
- **Enter** works only where the input itself handles it: `RenameDialog.qml:83`
  (`onAccepted: root.submitCurrent`), `SettingsDialog.qml:892` (password),
  `SettingsDragSpin.qml:171` (`onEditingFinished`). No dialog has a default button:
  `SettingsDialog` (Apply, `:1484-1493`), `FirstRunDialog` (Import, `:906-915`),
  `ObsImportDialog`, `PreflightDialog` all require Tab-ing to the button and pressing
  Space. That is legal but unusual; a user who types a password and presses Enter gets
  nothing (it is *not* wrong, just a surprise).
  **P3 fix:** add `Keys.onReturnPressed: root.submitCurrent()` on the `Popup` root of
  `FirstRunDialog` (only when `migrateBridge.canImport`) and
  `Keys.onReturnPressed: configBridge.apply()` in `SettingsDialog` when
  `configBridge.canApply && !configBridge.busy`.
- **The remote password field** (`SettingsDialog.qml:865-893`) is otherwise good:
  `echoMode: TextInput.Password` (`:873`), an accent focus border (`:889`), Enter
  commits, and the "Set"/"Clear" buttons are real `FerrousButton`s. What it lacks is a
  programmatic label (§5): the "Password" `Text` at `:855-863` is a sibling, and Qt does
  not associate it.
- **Plain-digit theme shortcuts** (`Main.qml:555-570`, `sequence: "1"`/`"2"`/`"3"`) do
  **not** steal digits from text fields: `QQuickTextInput::event` accepts
  `ShortcutOverride` for every key below `Qt::Key_Escape`
  (`qquicktextinput.cpp:1793-1797`). Verified, no action needed. They are, however,
  undiscoverable: the toolbar buttons (`Toolbar.qml:201-218`) show no accelerator.

### 1.9 Soundboard pad — the reference implementation

`SoundboardPad.qml:96-100, 284-305` is the only fully keyboard- and
screen-reader-shaped control in the shell:

```qml
96:    border.width: active ? 2 : (selected || activeFocus ? 1.5 : 1)
100:    activeFocusOnTab: true
284:   Keys.onPressed: … Space/Return press the pad
297:   Accessible.role: Accessible.Button
298:   Accessible.name: root.label
```

Copy this pattern for `SceneRow`, `SourceRow`, `ChannelStrip` and the device rows.

---

## 2. Focus order and traps

### 2.1 Settings (rail + tab content)

Creation order, which is also the Tab order:

1. header `Close` (`SettingsDialog.qml:338-342`)
2. search `TextField` (`:363`), `Clear` (`:397`)
3. the rail: one `FerrousButton` per schema tab plus "Remote control"
   (`:443-469`, `text: modelData.label` at `:451`)
4. the content `ScrollView` (`:501-508`) and the fields inside it
5. the footer: Restore defaults / Revert / Apply (`:1464-1493`), then the preset row
   (`:1512-1580`)

That order matches the visual layout, so it is usable. Three problems:

- **The rail is not announced as a tab list.** `FerrousButton` renders
  `selected: settingsDialog.activeTabId === modelData.id` (`:453`) but sets neither
  `checkable`/`checked` nor `Accessible.role: Accessible.PageTab`. With NVDA the rail is
  nine anonymous buttons and the current tab is invisible.
  **P2 fix:** on the rail button add
  `Accessible.role: Accessible.PageTab; Accessible.selected: settingsDialog.activeTabId === modelData.id; Accessible.name: modelData.label`.
- **The close button comes first.** Standard Windows dialogs put OK/Close last. Moving
  the header `Close` after the footer is a visual change, so instead give the popup an
  explicit entry point: `searchField.forceActiveFocus()` in `openDialog()` (currently
  `forceActiveFocus()` on the popup, `:66`). Then Tab starts at the thing the user
  came for.
- **Search results are skipped** (`:521-539`) because they are `Rectangle`+`TapHandler`.
  After typing a query the user must Tab *past* the results into the tab content, which
  now shows nothing matching. **P2 fix:** make the result row a `Button` (or add
  `activeFocusOnTab: true` + `Keys.onReturnPressed: settingsDialog.jumpToField(modelData)`)
  and give it `Accessible.role: Accessible.ListItem`.

### 2.2 The Properties dock with many rows

`PropertiesPanel.qml:108-330` is a `ColumnLayout` with **no scroll container**. The dock
is 300 px tall by default (`Main.qml:210-211`), the header + name + badge + 4
`TransformRow`s (40 px each, `TransformRow.qml:22`) + Reset/Apply + status ≈ 300 px, so
at the default size it just fits; with a long source name wrapping, or at 1100×700
(window minimum) it clips with no way to scroll. A keyboard user can then Tab into a
control that is not on screen.

**P2 fix:** wrap the content in `ScrollView { id: propsScroll; Layout.fillWidth: true;
Layout.fillHeight: true; ScrollBar.vertical.policy: ScrollBar.AsNeeded }` and reveal the
focused row from a helper (pseudo-code — QML has no built-in `ensureVisible`):

```qml
// FocusRevealer.qml — one instance per scroll container
Item {
    property Flickable target: null
    property Item focusItem: target && target.Window.window
                              ? target.Window.window.activeFocusItem : null
    onFocusItemChanged: reveal()
    function reveal() {
        if (!target || !focusItem)
            return
        const pt = focusItem.mapToItem(target.contentItem, 0, 0)
        if (pt.x < -1000 || pt.x > target.width + 1000)   // not our content subtree
            return
        const margin = 24
        if (pt.y < target.contentY + margin)
            target.contentY = Math.max(0, pt.y - margin)
        else if (pt.y + focusItem.height > target.contentY + target.height - margin)
            target.contentY = pt.y + focusItem.height - target.height + margin
    }
}
```

The x-range guard stands in for an ancestor test (QML does not expose
`QQuickItem::isAncestorOf`); it is sufficient because every scroll container here has a
single content column. The same missing behaviour affects
every other scroll container (§2.3) and is the single most repetitive P2.

### 2.3 Focus can land off-screen

Qt Quick does **not** scroll a `ScrollView`/`Flickable` to a newly focused child (unlike
Qt Widgets). Every scrollable panel therefore has "focus went somewhere invisible":

- `SettingsDialog.qml:501-508` (`contentScroll`) — Settings has up to 20+ fields per tab.
- `ControlsPanel.qml:248-268` — the four output cards.
- `MultiviewPanel.qml:353` — the tile/projector form.
- `VerticalPanel.qml:502-516` — the per-source placements `Flickable`.
- `StatsPanel.qml:126-143` and `:478-489` (choose-stats popup).
- `FiltersPanel.qml`, `SoundboardPanel.qml`, `TikTokDock.qml` — same pattern.

**P2 fix (one helper, applied everywhere):** a `FocusRevealer.qml` that attaches to the
scroll content's `Window.activeFocusItem` and adjusts `contentY` by
`item.mapToItem(contentItem, 0, 0).y` vs `contentY` + `height`, with a 24 px margin;
instantiate one per scroll container. Verify by tabbing to the last field of
Settings → Advanced with the popup at the default size: the field must scroll into view.

### 2.4 Modal popups do not trap Tab (P2)

`SettingsDialog.qml:42` (`modal: true`), `FirstRunDialog.qml:27`, `ObsImportDialog.qml:27`,
`SetupDialog.qml:26`, `PreflightDialog.qml:22`, `DiagnosticsDialog.qml:23` are all modal
overlay `Popup`s. A QML `Popup` is not a `FocusScope` fence for the Tab chain: the
dim layer blocks the mouse, but `Tab` walks the whole window's focus chain and can move
focus into the dock behind the dialog. (Reasoned from the focus-chain implementation,
`qquickitem.cpp:2680-2695`; confirm in the app — see §10.)

**P2 fix:** add to each dialog root

```qml
Keys.onTabPressed: { /* let Qt move within the popup */ }
```

is not sufficient; the reliable pattern is a `FocusScope` inside the popup's
`contentItem` plus explicit `KeyNavigation.tab`/`backtab` on the first and last control,
or set `Popup { … Keys.onPressed: if (event.key === Qt.Key_Tab) { … } }` and re-enter the
chain with `nextItemInFocusChain(true/false)` when the popup is the focus root. Minimum
acceptable: `FirstRunDialog` (it is the first thing a new user sees).

**Verify case:** open Settings, press Tab 40 times; focus must never reach the toolbar
behind the dim layer.

### 2.5 Dock close and focus return

- Closing by mouse (KDDW X): focus stays on the (now hidden) tab button; Qt moves it to
  the next visible item in the chain, which is *not* guaranteed to be the neighbouring
  dock. Nothing in `Main.qml` re-focuses after `dockLayout` changes.
- Closing by View menu (`Toolbar.qml:319-373`): the `Menu` closes and restores focus to
  the "View" button — sensible.
- **P2 fix:** the `Ctrl+W` command from §1.5 should, after `DockWidget::close()`, call
  `activatePanel(<neighbour id>)` or focus the first focusable item of the previous
  dock, so the keyboard user is never left with `activeFocusItem === null`.

### 2.6 Canvas editors

Both canvases are schematic and have no interactive handles worth trapping focus in:

- `PreviewPanel.qml:102-317` — the "canvas" is the shared-texture stage; the only
  controls over it are the `ComboBox` at `:216` (not a Tab stop, §1.3) and the "Popup"
  button at `:251`. There is no transform editor here at all (transforms live in
  Properties), so nothing is lost.
- `VerticalPanel.qml:205-390` — placement boxes are `DragHandler`-only (`:359`), but the
  per-source `SettingsDragSpin` rows (`:585-727`) are the keyboard equivalent and work.
  The canvas itself should be `Accessible.description`-annotated (§5) rather than
  focusable.

The one real focus risk is `SettingsDragSpin.qml:172-178`:

```qml
172:  onActiveFocusChanged: {
173:      if (!activeFocus)
174:          root.commitText()
```

Committing on focus-out is correct, but combined with `:80-83`
(`onValueChanged: if (!field.activeFocus) field.text = textFor(value)`) a value that
fails `DoubleValidator` is silently reverted with no message. **P3:** flash the field
border `Theme.warn` for 600 ms on a rejected commit.

---

## 3. Text scaling and integer pixels

### 3.1 Fractional `font.pixelSize` — one instance (P1)

`CLAUDE.md` and `ui-qt/README.md` record that Qt 6.8.3 fails on a fractional
`font.pixelSize`. Of **575** `font.pixelSize` declarations in `ui-qt/*.qml`, exactly one
is not an integer literal:

```qml
ui-qt/PreviewPanel.qml:175
175:   font.pixelSize: Math.max(20, Math.min(38, previewArea.width / 18))
```

`previewArea.width / 18` is fractional for almost every dock width (e.g. 720/18 = 40 →
clamped to 38; 500/18 = 27.78 → **27.78**). The label is the big placeholder shown when
no texture is available (`visible: … !sharedPreview.active`, `:169-172`) — i.e. exactly
the "engine: not built" state on a fresh clone, and the first thing a new user sees.

**Exact change:** `font.pixelSize: Math.round(Math.max(20, Math.min(38, previewArea.width / 18)))`.

**Verify case:** run with no `ferrous_ffi.dll`; the "LOCAL GRADIENT (FALLBACK)" text must
render at the default window size *and* after dragging the dock narrow (the string is
`sharedPreview.pathText`). Also grep-gate it in CI:
`cmake --build` cannot catch this, but a `qmlformat`/regex lint step can (see §3.5).

### 3.2 The type scale is dead code (P2)

`Theme.qml:39-47` declares the egui scale:

```qml
41:  readonly property real fontSmall: 10.5
42:  readonly property real fontBody: 12.5
43:  readonly property real fontHeading: 16
44:  readonly property real fontMono: 12
45:  readonly property real fontDisplay: 26
46:  readonly property real fontCaption: 10.5
47:  readonly property real fontDock: 10
```

**None of these seven tokens is referenced anywhere in `ui-qt/`** (`grep -n "Theme.font"
ui-qt/*.qml` → no matches), and there is no `font.pointSize` in QML at all. What ships is
a hand-written integer scale:

| size | declarations | share |
|---|---|---|
| 7 px | 4 | 0.7 % |
| 8 px | 129 | 22.4 % |
| 9 px | 220 | 38.3 % |
| 10 px | 151 | 26.3 % |
| 11 px | 41 | 7.1 % |
| 12 px | 8 | 1.4 % |
| 13 px | 11 | 1.9 % |
| 14 px | 2 | 0.3 % |
| 16 px | 6 | 1.0 % |
| 17 px | 2 | 0.3 % |

87 % of all text is 8–10 px logical (≈ 6–7.5 pt at 100 % DPI). The egui shell's body is
12.5 px; `FerrousButton` uses 12 (normal) / 10 (compact), so the Qt shell's body text is
smaller than the parity target and there is **no way for a user to enlarge it** — Qt
Quick's DPI scaling enlarges everything uniformly, and Windows' "Text size"
accessibility slider (which changes the system UI font, not QML `pixelSize`) has no
effect here.

**P2 fix (mechanical but broad):** re-point every `font.pixelSize: N` to
`Theme.px(N)` where

```qml
// Theme.qml
property real textScale: 1.0        // 1.00 / 1.15 / 1.30 — Settings → Accessibility
function px(n) { return Math.max(1, Math.round(n * textScale)) }
```

and expose `textScale` in Settings (`SettingsBridge`/`configBridge` is schema-driven, so
this is a `ui.text_scale` field like the egui `ui_scale`). `Math.round` in one place
also makes §3.1 impossible to reintroduce. 574 call sites is a scripted change:

```powershell
Get-ChildItem ui-qt\*.qml | ForEach-Object {
    (Get-Content $_.FullName -Raw) -replace 'font\.pixelSize:\s*(\d+)\b', 'font.pixelSize: Theme.px($1)' |
        Set-Content $_.FullName -NoNewline
}
```

then handle the one computed site by hand.

Cheaper interim: map the existing literals onto the seven tokens (8→fontDock,
9→fontSmall rounded, 10→fontDock/Small, 11→fontBody rounded, 12→fontMono,
16→fontHeading) and add `textScale` later.

### 3.3 Hard-coded heights vs text (P2, reasoned)

Qt scales both the font size and every `height:` by the same devicePixelRatio, so at
125/150/200 % nothing re-proportions and nothing clips *because of DPI*. The clipping
risk is font substitution (Segoe UI Variable missing → Segoe UI, or a fallback with
larger metrics) and the tightest fixed heights:

- `FerrousButton.qml:18` `implicitHeight: compact ? 22 : 30` with 10/12 px text — 6–9 px
  of slack, fine.
- `ChannelStrip.qml:278-326` — M/S/MON are `implicitHeight: 17` with 10 px text; their
  preferred widths (22 + 20 + 40 at `:281, 297, 315`) plus the 3 px `RowLayout` spacing
  total **88 px inside an 84 px strip** (`:50`), so the layout compresses MON below its
  preferred width and relies on `elide` (`FerrousButton.qml:32`). **P3 fix:** widen the
  strip to 92 (`ChannelStrip.qml:50`) or drop the "MON" label to "M•"/an icon.
- `SourcesPanel.qml:110-128` — 16 px pill, 8 px text, `elide`.
- `StatusBar.qml:13` `implicitHeight: 26` with 9–10 px text plus `elide` and seven
  `Layout.maximumWidth` clamps: at the 1100 px minimum window the bar elides most of its
  content (measured by reading: 210+170+300+190+300+280+240 + margins > 1100).
- `ChannelStrip.qml:243` `font.pixelSize: 7` (integrated LUFS) and
  `SettingsField.qml:350` `7` ("RESTART" badge): 7 px is below any legibility floor and
  the LUFS value is real data, not decoration. **P2:** raise `:243` to 8 px and widen
  `ChannelStrip.qml:50` from `implicitWidth: 84` to 92.

At 125/150/200 % (reasoning, not measurement — the app was not run):

- Every geometry value in this shell is a *logical* pixel; Qt multiplies by DPR, so the
  layout is identical in logical units at every scale. There is no 125 %-specific
  reflow bug to find in the QML.
- What does change is *available logical area*: a 1366×768 panel at 125 % gives
  1092×614 logical px, which is **smaller than `minimumWidth: 1100` / `minimumHeight: 700`**
  (`Main.qml:39-40`). The window is then created larger than the work area and the status
  bar / dock splitter at the bottom are off-screen. At 150 % (911×512) it is unusable.
  See §3.4.
- `ChannelStrip.qml:50-51` (`84 × 118`) and the mixer's horizontal packing get *more*
  logical room per pixel at higher DPI, so the mixer is fine; the strips simply become
  physically larger, which is the point.

### 3.4 Fixed sizes that do not fit a 125 % laptop (P1)

| Surface | size (logical px) | file:line | fits 1092×614? |
|---|---|---|---|
| Main window minimum | 1100 × 700 | `Main.qml:39-40` | **no** |
| First-run migration | 900 × 700 | `FirstRunDialog.qml:25-26` | **no** (height) |
| OBS import | 940 × 720 | `ObsImportDialog.qml:25-26` | **no** |
| Diagnostics | 900 × 660 | `DiagnosticsDialog.qml:21-22` | **no** |
| Setup & Benchmark | 820 × 664 | `SetupDialog.qml:24-25` | **no** |
| Pre-flight | 900 × 620 | `PreflightDialog.qml:20-21` | **no** (by 6 px) |
| Settings | 720 × 590 | `SettingsDialog.qml:40-41` | yes |

**Exact change (pattern, same for all six):**

```qml
width: Math.min(900, (parent ? parent.width : 900) - 48)
height: Math.min(700, (parent ? parent.height : 700) - 48)
```

with the body already inside a `ScrollView` (`ObsImportDialog` and `FirstRunDialog` both
have one) and the footer outside it but reachable because the popup now fits.
For the window: `minimumWidth: 1000; minimumHeight: 620` and make the *default* size
`Math.min(1440, Screen.availableWidth - 80)` / `Math.min(860, Screen.availableHeight - 80)`
via `Window`/`Screen.availableWidth` (the app imports `QtQuick.Window` in
`Toolbar.qml:4` already).

**Verify case:** set the display to 125 % on a 1366×768 panel, launch, open each dialog —
every footer button must be on screen and clickable.

### 3.5 Guard rails

Two cheap checks to stop regressions:

1. **Regex lint** (works on Windows CI, no Qt needed):
   `Select-String -Path ui-qt\*.qml -Pattern 'font\.pixelSize:\s*[0-9]+\.[0-9]'` must be
   empty, and every non-literal `font.pixelSize` must be `Theme.px(...)` (which rounds).
2. **`qmlformat`/`qmllint`** with the `QT_QML_IMPORT_DIR` from `main.cpp:228` catches
   unknown-property typos in `Accessible.*` (it flags attached-property names), which is
   the most likely error when §5 is applied mechanically.

### 3.6 App default font

`main.cpp:136-138`:

```cpp
136:    QFont appFont(uiFont);
137:    appFont.setPointSizeF(9.5);
138:    QGuiApplication::setFont(appFont);
```

A fractional *point* size is legal (only QML `pixelSize` is the 6.8.3 hazard), so this is
not a crash risk. It only affects text that does not set `font.pixelSize` — i.e. almost
nothing — so it is effectively unused and inconsistent with the 7–17 px literals.
**P3:** delete it or set it to the `pixelSize`-equivalent default and document the one
scale in `Theme.qml`.

---

## 4. Colour contrast

Computed with the WCAG 2.1 formula (`L = 0.2126R + 0.7152G + 0.0722B`, linearised
channels; `ratio = (Lmax+0.05)/(Lmin+0.05)`), from the exact values in
`ui-qt/Theme.qml:51-128`. AA body text = 4.5:1, large (≥18.66 px bold / 24 px) and UI
components = 3:1. Nearly all text in this shell is 8–11 px, so **4.5:1 is the bar**.

### 4.1 Graphite (`Theme.qml:55-64`)

| pair | ratio | verdict |
|---|---|---|
| `text #e9edf4` on `panel #101318` | **15.85** | pass |
| `text` on `surface #191e26` | **14.25** | pass |
| `muted #8b95a7` on `panel` | **6.16** | pass |
| `muted` on `surface` | **5.54** | pass |
| `muted` on `hoverSurface #2b3037` (`:230`) | **4.40** | **fails 4.5** (hovered button labels) |
| `faint #5d6879` on `panel` | **3.30** | **fails** as body text |
| `faint` on `surface` | **2.97** | **fails** |
| `faint` on `bg #08090c` | **3.53** | **fails** |
| `accent #6aa7ff` on `panel` | **7.61** | pass |
| `accent` on `surface` | **6.84** | pass |
| `accent` on `accentSoft #293951` (`:237`) | **4.77** | pass (barely) |
| `onAccentInk #07101f` on `accent` | **7.78** | pass |
| `accent2 #a78bfa` on `surface` | **6.15** | pass |
| selected row: `text` on `selectionFill #2f4769` (`:236`) | **8.03** | pass |
| `live/rec #e5484d` on `panel` | **4.76** | pass |

### 4.2 Studio Glass (`Theme.qml:79-89`)

| pair | ratio | verdict |
|---|---|---|
| `text #f1ecff` on `panel #17112a` | **15.81** | pass |
| `text` on `surface #241d42` | **13.68** | pass |
| `muted #b4a7d1` on `panel` | **8.16** | pass |
| `muted` on `surface` | **7.06** | pass |
| `faint #8b7aa9` on `panel` | **4.74** | pass |
| `faint` on `surface` | **4.10** | **fails** as body text |
| `accent #c084fc` on `panel` | **6.91** | pass |
| `accent` on `surface` | **5.98** | pass |
| `accent` on `accentSoft #433267` | **4.20** | **fails** |
| `onAccentInk #170a2b` on `accent` | **7.13** | pass |
| `accent2 #5eead4` on `surface` | **10.68** | pass |
| selected row: `text` on `#523973` | **8.30** | pass |

### 4.3 Broadcast (`Theme.qml:110-119`)

| pair | ratio | verdict |
|---|---|---|
| `text #ffffff` on `panel #141416` | **18.40** | pass |
| `text` on `surface #1e1e22` | **16.61** | pass |
| `muted #9c9ca6` on `panel` | **6.76** | pass |
| `muted` on `surface` | **6.11** | pass |
| `faint #6a6a74` on `panel` | **3.44** | **fails** as body text |
| `faint` on `surface` | **3.11** | **fails** |
| `accent #ff3b30` on `panel` | **5.19** | pass |
| `accent` on `surface` | **4.68** | pass |
| `accent` on `accentSoft #4b2425` | **3.75** | **fails** |
| **`onAccentInk #ffffff` on `accent`** | **3.55** | **fails** (accent buttons, 10–12 px) |
| `accent2 #ff8a3d` on `surface` | **7.08** | pass |
| selected row: `text` on `#66221f` | **11.58** | pass |

### 4.4 Cross-theme failures

1. **`Theme.faint` (P1).** `Theme.qml:61` (`#5d6879`), `:86` (`#8b7aa9`), `:116`
   (`#6a6a74`). It is used for every caption, id, path, meta label and header at 8–9 px —
   e.g. `ScenesPanel.qml:89-96` (`"SCENES"`), `ChannelStrip.qml:240` (LUFS text),
   `StatusBar.qml:86`, and on a `surface` card in `ControlsPanel.qml:155` (output path on
   the `Theme.surface` card at `:68`) → **2.97:1 in Graphite**, 3.11:1 Broadcast,
   4.10:1 Glass.
   **Exact change:** raise `faint` per palette so it clears 4.5:1 on `surface` (the
   lighter of the two backgrounds):
   - Graphite: `#7b8798` → 4.59:1 on `surface` (5.11 on panel).
   - Studio Glass: `#96849f` → 4.59:1 on `surface` (5.30 on panel).
   - Broadcast: `#8a8a95` → 4.87:1 on `surface` (5.39 on panel).
   These keep `faint < muted` in luminance, so the hierarchy survives. If a designer
   insists on the current `faint`, the alternative is to use `faint` only for
   non-text (rules, ticks), which is a much larger edit.
   **Verify case:** screenshot all three themes at 100 % and re-run the table above; every
   `faint` row ≥ 4.5.
2. **Broadcast `onAccentInk` (P1).** `Theme.qml:119` `onAccentInk: "#ffffff"` on
   `accent "#ff3b30"` = 3.55:1. This is the text on every accent `FerrousButton` in
   Broadcast (`FerrousButton.qml:34-35, 48-53`), including "● Record" and "Apply".
   **Exact change:** `onAccentInk: "#1a0000"` (5.67:1) for Broadcast — or keep white and
   darken `accent` to `#c22a22` (white on that = 5.76:1), but `accent` is the tally colour
   and should stay bright, so change the ink.
3. **`danger` buttons (P1).** `FerrousButton.qml:55-61` fills with `Theme.rec #e5484d`
   and `:34-35` prints `Theme.accentInk` on it. `accentInk` is
   `#07101f / #170a2b / #ffffff` per theme → Graphite 4.86, Glass 4.81, Broadcast
   **3.91** (fail) for "■ Stop record", "Clear" password, etc.
   **Exact change:** in `FerrousButton.qml`, use a fixed dark ink on the danger fill —
   `color: control.danger ? "#120306" : …` → 5.15:1 on `#e5484d` in all three themes.
4. **Selected buttons (P1).** `FerrousButton.qml:36-37` (`selected` → `Theme.accent`) on
   `:62-63` (`selected || checked` → `Theme.accentSoft`): 4.77 / **4.20** / **3.75**.
   Affects the theme switcher (`Toolbar.qml:204, 210, 216`), the glass-level buttons
   (`:237-251`), the Settings rail (`SettingsDialog.qml:453, 466`), mixer Solo/Monitor
   (`ChannelStrip.qml:301, 319`), Properties "Visible" (`PropertiesPanel.qml:204`) and the
   filter/pad toggles.
   **Exact change:** use `Theme.text` for a selected label (9.95 / 9.62 / 13.31 on
   `accentSoft`) and signal selection with the existing fill plus the `accent` border at
   `:74-75`.
5. **Graphite `muted` on hover (P3).** 4.40:1; `Theme.hoverSurface` (`:230`) is
   `surface` + 8 % white. Either accept (transient hover) or lighten hover to 0.06.
6. **Solo-dimmed strips (P2).** `ChannelStrip.qml:55` `opacity: root.silencedBySolo ?
   0.52 : 1.0` dims the *whole* strip including its still-clickable M/S/MON labels:
   effective `muted@52 % on panel` = **1.75 (Graphite) / 2.18 (Glass) / 1.82 (Broadcast)**.
   The dim is a status cue, not a disabled state — the buttons work. **Exact change:**
   `0.52 → 0.75` (≈ 3.9–4.0:1 in all three themes, still visibly dimmed) or dim only the
   meter well (`:177-221`) and keep labels at full opacity.

Status colours (`live/ok/warn`, `Theme.qml:256-259`) pass on all three panels
(4.67–11.0). Decorative meter fills inside the `Qt.rgba(0,0,0,0.45)` well are exempt
(not text, not controls).

---

## 5. Semantics (screen-reader shape of the widgets)

### 5.1 What exists

**Five lines of `Accessible.*` in the whole shell**, all in one file:

```
ui-qt/SoundboardPad.qml:297-305   role / name / description / pressed / onPressAction
```

Everything else relies on Qt's defaults, which are narrower than they look:

| Type | Default accessible name | Default role | Consequence here |
|---|---|---|---|
| `Button`/`CheckBox` | `text()`, amp-stripped (`qquickabstractbutton.cpp:1290` `maybeSetAccessibleName`) | Button / CheckBox | **has** a name — but for icon-only buttons it is the glyph: see below |
| `ComboBox` | current **value** (`qquickcombobox.cpp:483, 2277`) | ComboBox | name is "Saved stream settings", never "Stream session preset" |
| `TextField` | **empty** | EditableText | every field is announced as "editing" with no label |
| `Slider` | empty | Slider | the mixer fader is an unnamed slider with no unit |
| `Text`/`Rectangle` | none | none / StaticText | meters, chips, canvas boxes, dock titles are silent |
| KDDW `TabButton` | `text` | PageTab (`qquicktabbutton.cpp:55-57`) | dock tabs are correctly announced |

Icon-only buttons whose whole accessible name is a glyph — NVDA reads
"plus", "minus", "pencil", "M", "S", "MON":

```
ui-qt/ScenesPanel.qml:108-129     "+"  "−"  "✎"
ui-qt/SourcesPanel.qml:140-167    "+"  "−"  "✎"
ui-qt/ChannelStrip.qml:278-310    "M"  "S"
ui-qt/ChannelStrip.qml:312-326    "MON"
ui-qt/Toolbar.qml:233-253         "S"  "L"  "F"   (glass level)
ui-qt/Toolbar.qml:449-467         "● Record" / "■ Stop record"
```

"Docked" text-based buttons ("Session", "Hide", "Save") are fine.

### 5.2 Is `Accessible` even active in this build?

Yes. Verified from the shipped headers, not assumed:

```
D:\Qt\6.8.3\msvc2022_64\include\QtGui\qtgui-config.h:101
#define QT_FEATURE_accessibility 1
```

and no `QT_NO_ACCESSIBILITY` in `ui-qt/CMakeLists.txt:217-224`. The Windows UI Automation
bridge lives inside `Qt6Gui.dll`; `Accessible` attached properties are therefore live as
soon as a client (NVDA, Narrator's scan mode, Inspect.exe) attaches. No build flag or
`QT_ACCESSIBILITY` environment variable is needed on Windows (that one is X11/AT-SPI;
`QT_FEATURE_accessibility_atspi_bridge -1` here, which is expected).

### 5.3 Minimum set of additions for NVDA to be usable

Ordered by value per line of code:

1. **Label every field** (~60 sites). In `SettingsField.qml`, the label `Text` at
   `:325-336` (`text: root.field.label …`) is a sibling of the control, and Qt has no
   `Accessible.labelFor` in QML. Add to each control:
   `Accessible.name: root.field.label !== undefined ? root.field.label : root.field.path`
   — at `:356` (`CheckBox`), `:368` (`SettingsDragSpin` → put the name on its inner
   `TextField`, `SettingsDragSpin.qml:148`), `:382`
   (`TextField`), `:435` and `:473` (`ComboBox`), `:516` (mask
   `CheckBox`), `:534` (size `CheckBox`), `:594` (colour `TextField`).
   Then the same for the hand-written dialogs: `SettingsDialog.qml:363` (search),
   `:796` (port), `:866` (remote password → `Accessible.name: "Remote control password"`
   plus `Accessible.description: "Leave empty to keep the stored password"`),
   `ControlsPanel.qml:340-359` (server / stream key → name + description
   "Sent to the engine only; never logged").
2. **Name the sliders and expose the value.** `ChannelStrip.qml:122-170` (fader) and
   `TransformRow.qml:99-146` (transform slider):

   ```qml
   Accessible.role: Accessible.Slider
   Accessible.name: root.label + " volume"
   Accessible.description: root.volumeDb.toFixed(1) + " dB, minus 60 to plus 6"
   ```
   Qt 6.8 gives `QQuickSlider` no `QAccessibleValueInterface`, so a screen reader cannot
   read the percentage; the description above is the pragmatic substitute (update it from
   a `Connections` on the value so it does not freeze).
3. **Name the icon buttons** (`+`, `−`, `✎`, `M`, `S`, `MON`). One line each:
   `Accessible.name: "Add scene"` etc. For the mixer use "Mute " + `root.label`,
   "Solo " + `root.label` (the tooltips at `:289, 305, 322` already carry exactly the
   right strings — reuse them).
4. **Meters as values, not shapes.** `ChannelStrip.qml:176-222` (peak/RMS/held) and
   `:258-272` (loudness bar): give the containing `Item` (the strip root, `:18-55`)
   `Accessible.role: Accessible.Grouping` + `Accessible.name: root.label + " channel"` +
   `Accessible.description: <muted/solo/dB/peak>`. A live-updating description on a
   30 Hz meter is an NVDA flood; gate it to the loudness value (4 Hz) and describe the
   peak as a bucketed word ("hot", "nominal", "silent") rather than a number.
5. **Dock tabs already work** (KDDW `TabButton` → name + PageTab). What is missing is the
   *dock contents*: each dock root should be
   `Accessible.role: Accessible.Grouping; Accessible.name: "Scenes dock"` so NVDA has a
   container to announce when focus enters. One line per panel root
   (`ScenesPanel.qml:9`, `SourcesPanel.qml:9`, `PreviewPanel.qml:10`,
   `ControlsPanel.qml`, `PropertiesPanel.qml:10`, `MixerPanel.qml`,
   `StatsPanel.qml`, `PerformancePanel.qml`, `MultiviewPanel.qml`, `VerticalPanel.qml`).
6. **Announce engine events.** The toast (`Main.qml:431-468`) is invisible to a screen
   reader. Qt Quick has no live-region API, but a short-lived hidden item with
   `Accessible.role: Accessible.AlertMessage` and `Accessible.name: root.toastText`
   created on the event is announced when focus is not required (role-driven clients
   pick it up). Cheapest correct alternative: put the last event in the status bar text
   (`StatusBar.qml:73-81`, already there) and make the status bar
   `Accessible.role: Accessible.StatusBar` + `Accessible.name: <concatenated state>`.
7. **State, not just names, on toggles.** `FerrousButton.qml:12-15` exposes
   `accent/danger/compact/selected` as custom properties but the underlying `Button` is
   not `checkable`, so `checked` is never true and NVDA cannot say "pressed". Set
   `checkable: true` on the toggles (theme buttons `Toolbar.qml:201-253`, glass level,
   "Visible" in `PropertiesPanel.qml:201`, mixer Solo/Monitor, VerticalPanel "Visible")
   and bind `checked:` to the current state.

Not worth doing: roles for the schematic canvases (`MultiviewPanel.qml:175-348`,
`VerticalPanel.qml:216-390`) — they are previews of a geometry document that the form
fields already expose. Give each one `Accessible.ignored: true` so NVDA does not walk 20
decorative rectangles, and rely on item 4/5 for the data.

---

## 6. Motion and timing

### 6.1 No reduced-motion preference (P2)

The egui shell has one (`ui.reduce_motion`, still mentioned to the user by the migration
dialog at `FirstRunDialog.qml:627`), but **the Qt shell has no equivalent**: nothing in
`ui-qt/` reads a motion setting, and `Theme.qml:268` hard-codes

```qml
readonly property int animMs: 90
```

Twenty-five `Behavior`/animation sites use it (`FerrousButton.qml:42, 78-79`,
`SceneRow.qml:39, 109`, `SourceRow.qml:41, 124`, `ChannelStrip.qml:56, 99, 152, 167-168,
232`, `TabBtn.qml:42`, `ControlsPanel.qml:75`, …). None is long or flashing — the worst
offender by duration is `SetupDialog.qml:611-624` (a 1100 ms two-step
`SequentialAnimation on x`, i.e. the auto-tune progress shine) and
`SoundboardPad.qml:221-239` (260–750 ms ripple on pad press).

**Exact change:**

```qml
// Theme.qml
property bool reduceMotion: false          // Settings → Accessibility
readonly property int animMs: reduceMotion ? 0 : 90
```

and in the three places that do not use `animMs` (`SetupDialog.qml:617, 623` 1100 ms;
`SoundboardPad.qml:115` 70 ms, `:229, 237` 260+70·i):
`duration: Theme.reduceMotion ? 0 : N`. `Behavior` with `duration: 0` still applies the
final value, so nothing breaks. Persist `ui.reduce_motion` through the existing
`configBridge` document (it is a schema bool, so no C++ change).

Windows' own "Show animations" setting (`SPI_GETCLIENTAREAANIMATION`) is not exposed by
Qt; reading it once at startup and seeding `Theme.reduceMotion` needs a `SystemParametersInfo`
call in `main.cpp` (3 lines, `user32` is already linked, `CMakeLists.txt:210`). Do this
only if the owner wants OS-following behaviour; the in-app switch is the requirement.

### 6.2 Timers shorter than ~1.5 s that a user could miss

None that are user-facing messages:

| timer | file:line | what it does | verdict |
|---|---|---|---|
| 6000 ms | `Main.qml:405-409` | engine-event toast lifetime | fine |
| 1400 ms | `SoundboardPanel.qml:647-658` | auto-stop of a pad *preview* | fine (state, not a message) |
| 450 ms | `TikTokDock.qml:396-404` | category search debounce | fine |
| 400 ms | `SoundboardPad.qml:277-282` | accessibility press release | fine |
| 250 ms | `ControlsBridge` poll (`ui-qt/README.md` “Polling and events”) | output snapshot | not UI |
| 250 ms | hotkey repeat guard | hotkeys | **not a UI timeout** (per the task) |
| 140 / 120 / 60 ms | `PropertiesPanel.qml:99-104`, `SoundboardPad.qml:272`, `Main.qml:976` | commit debounce, pad flash, layout pass | not user-facing |

The one thing a keyboard user can miss is not a timer: `SettingsDialog.lastActionText`
and the error row (`:1404-1461`) update but are never announced (§5.6), so "edits
reverted" / "document reset" / failure reasons are silent for a screen-reader user.
Same for the pre-flight "fix applied" rows.

---

## 7. Native child windows and DPI

Three native children exist, all DPR-aware in code:

| child | geometry | scale handling | evidence |
|---|---|---|---|
| WebView2 page (`webviewhost.cpp`) | `mapRectToScene × dpr`, `put_Bounds` in physical px | `put_RasterizationScale(dpr)` on change (`:595-598`), `screenChanged → updateGeometry()` (`:170-171`), `put_ShouldDetectMonitorScaleChanges(FALSE)` (`:354`) — the host drives it, WebView2 does not | `[browser] geometry … DPR %5` log at `:613-620` |
| Preview fallback HWND (`previewcontroller.cpp`) | `lround(scene × dpr)` (`:285-289`), `SetWindowPos` (`:309`) | recomputed each geometry pass; `screenChanged` connected (`:149`) | `[preview-stats] … dpr=` at `:418-422` |
| VST3 editor (`vst3editorhost.cpp`) | physical px (`:448-451`) | `setDpiScale(plugin, dpr)` and re-read size on change (`:461-478`); failure to rescale is logged and tolerated (`:473-475`) | `[vst3] set_dpi_scale %1 -> rc %2` |

**Airspace contract today.** `Main.qml:131-144` binds `browserBridge.covered` to seven
overlay conditions (evidence overlay, toast, View menu, preview popup, and the five
dialogs); `:150-163` does the same for the VST3 editor. The known limits are documented
in `docs/KNOWN-ISSUES.md` KI-21 (“mixed-DPI monitor moves are not validated, and the
browser has no … accessibility”), and the egui-era rationale is in
`docs/QT-UI-INVENTORY.md:170,174`.

What the code does **not** do, and what it would take to validate:

1. **No `WM_DPICHANGED` handling.** Re-layout is driven by Qt's `screenChanged` +
   geometry tick. That is *usually* enough, but between the DPI change and the next
   geometry pass the child keeps the old pixel rect, so a flash of wrong-size content is
   expected on a monitor hop. **Validation:** two monitors at 100 % and 150 %, drag the
   whole window across with the Browser dock open and the fallback preview enabled, and
   watch for `[browser] geometry … DPR 1.50` after the move (it is logged only when the
   rect or DPR changes, `:613`). Capture the dock side-by-side with the page.
2. **No per-window DPR across a floating dock.** A floated Browser dock gets its own
   `FloatingWindow` with its own DPR; `onDockWindowChanged` (`:177-229`) rebinds and
   reparents (`put_ParentWindow`, `:203`) and re-applies `RasterizationScale` from the
   *new* window (`:226`). This path is untested in the tree — no verify step floats the
   Browser dock while it holds a live page.
3. **Focus ownership at mixed DPI is unchanged by DPI** but is intertwined: `GotFocus`
   clears QML `activeFocus` (`:406-420`), `returnFocusToQt()` restores the OS focus to
   the Qt top-level (`:677-685`), and `QML press` grabs it back (`:791-797`). Any
   accessibility client probing the window will see *two* focus owners (the HWND and the
   QML item), which is what makes WebView2 unfixable for screen readers without
   `UIA` bridging — hence KI-21.
4. **HDR** is not addressed anywhere in the shell: there is no colour-space query, and
   the preview path presents BGRA8. Out of scope for this audit but it belongs in the
   same hardware matrix (see §10).

Everything above is **unvalidated**: no monitor pair, no DPI log capture, no
auto-repeat of a floating browser exists in the tree. The `--verify` harness cannot
cover it because it captures PNGs from a single-DPI session.

---

## 8. Screen readers — summary of what Qt gives for free

For NVDA on Windows, with this build:

- **Free:** every `Button`/`TabButton`/`CheckBox` has a name from its text and the right
  role; `TextField` is an editable-text object with the text interface; `Slider` is a
  Slider; KDDW dock tabs are PageTabs with the dock title; focus notifications follow
  `activeFocus`; `Popup`/`Dialog` dim layers are ignored.
- **Free but useless:** `ComboBox` announces its *value*; icon-only buttons announce
  glyphs; list rows and swatches that are `MouseArea`-only never exist as objects at all.
- **Missing:** names on ~60 fields, names on sliders and meters, any state on custom
  toggle buttons, any announcement of the toast/status changes, and any container role
  on the docks.
- **Not fixable in QML:** the WebView2 page (native HWND, KI-21) and the VST3 editor
  (plugin-owned HWND) are outside the QML accessible tree.

The minimum viable set is §5.3 items 1, 2, 3, 5 — roughly 80 one-line additions, all
mechanical, no C++ changes. Item 6 needs one small QML item.

---

## 9. What the egui shell had that this shell lost

Useful parity context while fixing (from `docs/QT-UI-INVENTORY.md:121` and the task
brief):

| egui | Qt shell today |
|---|---|
| `accesskit` feature, `WidgetInfo` on hand-painted rows | 5 `Accessible` lines, one file |
| source-list Enter/Space/arrows (`app.rs:1641-1670`) | none (MouseArea rows) |
| focus rings `widgets.rs:172-177` | none on buttons |
| `ui.reduce_motion` / “Settings > Animations” | none |
| `ui_scale` 0.85–2.0 | none (fixed px) |
| 12.5 px body | 8–10 px for 87 % of text |

---

## 10. Unvalidated

These cannot be settled by reading the tree. Each has the check that closes it.

1. **Mixed-DPI monitor pair (100 % + 125/150 %).** Move the window (docked and with the
   Browser dock floated) across the boundary; capture `[browser] geometry … DPR`,
   `[preview-stats] … dpr=`, `[vst3] editor opened … DPR` and a screenshot of each child
   against its QML placeholder. Also confirm no 1 px seam appears with
   `PassThrough` rounding (`main.cpp:103-105`) — hairlines at 125 % land on 1.25 device
   px and *will* be soft; decide whether `RoundPreferFloor` is preferable for the 1 px
   frames. **Owner hardware.**
2. **NVDA (or Narrator) session.** Read order in Scenes/Sources, the Settings rail, the
   Mixer, and whether a modal popup lets Tab escape into the window behind it (§2.4).
   Everything in §5 is a prediction from the Qt source, not an observation.
3. **Keyboard-only run-through** of the four P1 wizards (OBS import, first-run
   migration, Setup, Diagnostics). The migration dialog should already be completable
   (checkboxes + buttons); the OBS import is not (§1.7).
4. **Focus-trap behaviour of `Popup { modal: true }`.** Reasoned from the focus-chain
   implementation; needs one Tab-through.
5. **Whether `ScrollView` scrolls to a focused item.** Qt Quick's behaviour is "no";
   confirm with Settings → Advanced and a 20-field tab.
6. **Text scaling at 200 %** with the `Theme.px` change applied — legibility and the
   fixed-width Settings label column (196 px, `SettingsField.qml:326`) which will need
   to become `Layout.preferredWidth: Math.max(196, contentWidth)` once text can grow.
7. **HDR.** No colour-space handling exists in the preview path; needs an HDR monitor
   and a decision (see `docs/GPU-BUDGET.md` before adding any conversion pass).
8. **Accessibility of the Windows UIA bridge over a 60 fps preview.** NVDA can stall a
   scene graph; measure CPU with the Stats dock open and NVDA attached.

---

## 11. Prioritised fix list

Each line: **file:line** — exact change — verify case. P1 = blocks use, fails WCAG, or
hits a known crash class.

### P1 (10)

1. `ui-qt/FerrousButton.qml:33-43, 71-77` — add a `visualFocus` ring (2 px
   `Theme.text` border + `Theme.text` label), as in §1.2. — Verify: Tab through the
   toolbar and a dock in all three themes; ring visible, layout unchanged.
2. (Moved to P2 — the Tab-stop premise was disproved; see §1.3.) All 21 `ComboBox`
   sites — add an `activeFocus` border only, **not** `activeFocusOnTab`. — Verify: Tab
   reaches each combo (already does), the ring shows, Up/Down changes the value.
3. `ui-qt/MixerPanel.qml:627-659, 683-715` — replace the `TapHandler`-only delegates with
   a focused `ListView` (`keyNavigationEnabled`, `currentIndex`, `Keys.onReturnPressed`)
   as in §1.4. — Verify: switch desktop and mic devices with the keyboard only; the
   bridge log shows `setDevice`.
4. `ui-qt/ObsImportDialog.qml:331-334, 378-384` — same treatment for the collection and
   profile lists. — Verify: complete the whole import with the pointer parked.
5. KDDW dock chrome (§1.5): add `Ctrl+W` / `Ctrl+Shift+W` commands in `Main.qml:555-573`
   + `docklayoutcontroller.*`, and stage `ui-qt/kddw-patch/TitleBar{Button,}.qml`
   (Accessible + `activeFocusOnTab` + `Keys`). — Verify: close and float a dock with the
   keyboard; NVDA announces "Close dock".
6. `ui-qt/ScenesPanel.qml:132-211` and `ui-qt/SourcesPanel.qml:176-285` — focusable
   `ListView` with `keyNavigationEnabled`, `currentIndex` bound to the selection, `Del`
   and `Enter` handlers, and a 2 px focus ring on the delegate. — Verify: arrow-select,
   rename, delete with the keyboard; mouse behaviour unchanged.
7. `ui-qt/PreviewPanel.qml:175` — `Math.round(...)` around the computed `pixelSize`. —
   Verify: launch without the engine DLL, gradient placeholder text renders at 3 dock
   widths; add the regex lint (§3.5).
8. `ui-qt/Theme.qml:61, 86, 116` — raise `faint` to `#7b8798` / `#96849f` / `#8a8a95`. —
   Verify: rerun the §4 table, all `faint` rows ≥ 4.5; screenshots of the three themes.
9. `ui-qt/Theme.qml:119` (`onAccentInk` for Broadcast) and
   `ui-qt/FerrousButton.qml:34-35, 55-61` (danger ink) — dark ink on the accent/red
   fills (`#1a0000`, `#120306`). — Verify: Broadcast "● Record", "Apply" and every
   "Clear"/"Stop" button ≥ 4.5:1 in all three themes.
10. `ui-qt/FerrousButton.qml:36-37, 62-63` — selected label becomes `Theme.text`
    (keep the `accentSoft` fill + accent border). — Verify: theme switcher, settings rail
    and mixer Solo all ≥ 4.5:1 in all three themes.
11. `ui-qt/Main.qml:39-40` and the six dialogs in §3.4 — clamp width/height to the
    available area. — Verify: 125 % on 1366×768, every dialog and the main window fit.

### P2 (12)

1. `ui-qt/SettingsDialog.qml:453, 446-455` — rail buttons get
   `Accessible.role: PageTab` + `Accessible.selected`. — Verify: NVDA announces "General,
   tab, selected".
2. `ui-qt/SettingsDialog.qml:66` — `searchField.forceActiveFocus()` on open. — Verify:
   Tab immediately reaches the search box.
3. `ui-qt/SettingsDialog.qml:521-539` — search results become focusable (Button or
   `activeFocusOnTab` + Enter). — Verify: type "fps", Tab, Enter jumps to the field.
4. Scroll-to-focus helper (§2.3) applied to `SettingsDialog.qml:501`,
   `ControlsPanel.qml:248`, `MultiviewPanel.qml:353`, `VerticalPanel.qml:502`,
   `StatsPanel.qml:126, 478`. — Verify: Tab to the last field of Settings → Advanced; it
   is visible.
5. `ui-qt/PropertiesPanel.qml:108-330` — wrap in a `ScrollView`. — Verify: 1100×700
   window, all four transform rows reachable and visible.
6. Modal popups: stop Tab escaping (§2.4), start with `FirstRunDialog.qml:20-32`. —
   Verify: 40 Tabs never reach the toolbar.
7. Accessible names on fields (§5.3.1): `SettingsField.qml:356, 368, 382, 435, 473, 516,
   534, 594` (+ `SettingsDragSpin.qml:148`), `SettingsDialog.qml:363, 796, 866`,
   `ControlsPanel.qml:340-359`. —
   Verify: NVDA reads "Frame rate, editing, 60".
8. Accessible names on icon buttons (§5.3.3): `ScenesPanel.qml:108-129`,
   `SourcesPanel.qml:140-167`, `ChannelStrip.qml:278-326`, `Toolbar.qml:233-253`. —
   Verify: NVDA says "Add scene", "Mute MIC".
9. Slider names/values (§5.3.2): `ChannelStrip.qml:122-170`, `TransformRow.qml:99-146`. —
   Verify: NVDA reports "MIC volume, Slider, 0.0 dB".
10. `ui-qt/Theme.qml:268` — `reduceMotion` + `animMs: reduceMotion ? 0 : 90`, applied to
    the four literal-duration animations. — Verify: toggle on, no transitions anywhere.
11. `ui-qt/ChannelStrip.qml:55` — solo dim `0.52 → 0.75` (or dim only the meter). —
    Verify: dimmed strip labels ≥ 3:1 and visibly dimmer.
12. Dock containers get `Accessible.role: Grouping` + name (§5.3.5, 10 panel roots). —
    Verify: NVDA announces "Scenes dock, grouping" on entry.

### P3 (9)

1. `ui-qt/ControlsPanel.qml:312-337` and `ui-qt/PreviewPanel.qml:242-248` — give the two
   combo backgrounds the same `activeFocus` branch as the rest (§1.3).
2. `ui-qt/StatusBar.qml:30-39, 211-212` — the engine tooltip hangs off the 6 px dot
   only; attach it to the status text too, and make the bar
   `Accessible.role: StatusBar`.
3. `ui-qt/ChannelStrip.qml:243` — 7 px LUFS text → 8 px and strip width 84 → 92 (§3.3).
4. `ui-qt/ChannelStrip.qml:76-79` — add `Keys.onMenuPressed`/`Shift+F10` on the strip
   root to open `channelMenu` (and make the strip `activeFocusOnTab: true`).
5. `ui-qt/SettingsDialog.qml:1440-1444` — error-path chips as focusable rows.
6. Enter commits in the wizards (§1.8): `FirstRunDialog` Import, `SettingsDialog` Apply
   when `canApply`.
7. `ui-qt/SettingsDragSpin.qml:172-178` — flash `Theme.warn` on a rejected commit.
8. `ui-qt/main.cpp:136-138` — drop the unused `setPointSizeF(9.5)` or document it (§3.6).
9. `ui-qt/Toolbar.qml:201-218` — show the `1`/`2`/`3` accelerators in the theme buttons'
   tooltips so the shortcut set is discoverable.

### Status — 2026-12-04 (commit-less working tree; another agent commits)

Landed and verified by `ferrous_qt.exe --verify` (exit 0, zero QML warnings, 0 contrast
failures): P1 #1 (focus ring in `FerrousButton`, 2 px `Theme.text`, `visualFocus`),
#7 (`Math.round` placeholder + `\d+\.\d+` literal lint printed by the CMake verify step),
#8 (`faint` → `#7b8798`/`#96849f`/`#8a8a95`; 5.11/4.59, 5.30/4.59, 5.39/4.87 panel/surface),
#9 (Broadcast `onAccentInk` → `#1a0000` = 5.67:1; danger ink `#120306` = 5.15:1),
#10 (selected label `Theme.text` on `accentSoft` = 9.89/9.64/13.33), #11 (main window and
the six dialogs clamp to `Screen.desktopAvailable*`), #3/#4 (Mixer device lists and the OBS
collection/profile lists are focusable lists with a current row, ring and Enter/Space),
#6 (Scenes/Sources lists are Tab stops with Up/Down/Home/End selection, Enter/F2 rename,
Del delete, Space visibility in Sources, 2 px ring on the current row only while focused).
P2 #1 (Settings rail `PageTab` + `selected`) and #8's icon buttons (`Add/Remove/Rename`,
`Mute/Solo/Monitor`, glass `S/L/F`) also landed.

One latent bug surfaced while verifying #9: a root-level QML property named `onAccentInk`
is parsed as a signal handler and its binding is silently dropped, so `Theme.onAccentInk`
had been **black** in all three themes (the palette tokens were never reached). The
resolved token is now `Theme.accentInk` (bound to `active.onAccentInk`), which is the value
the component already read as `accentInk`, so the intent of the palette is finally what
renders: 7.78 / 7.13 / 5.67 on the accent fills. The `qt-theme-spike` copy of Theme.qml
has the same shape and was left untouched (out of scope).

KDDW chrome (§1.5 item 1 only): `Ctrl+W` / `Ctrl+Shift+W` plus View → "Close/Float focused
dock" act on the focused dock and park focus on the toolbar's View button. The dock is
resolved as `DockWidget.isFocused`, then the dock whose panel rect contains the window's
active-focus item, then `DockLayoutController.lastActivated` (new property, set by
`activatePanel`) — KDDW can drop its group focus after a QML popup closes. The patched
`TitleBarButton.qml`/`TitleBar.qml` is **deferred**: staging a KDDW QML override would have
to track 2.5.1's title bar, and the app-side route closes and floats from the keyboard
without it. Dock maximise stays mouse-only (no QML API in 2.5.1).

Not verified: any NVDA/Narrator announcement (no screen reader in this session — every
`Accessible.*` addition is shape-only until §10.2 runs); a live keyboard device switch in
the evidence run (this machine's engine cannot reopen the original "system default"
device, so the switch would not be reversible — the handler, row resolution and bounds
guard are logged, and the FFI call itself is covered by the failed-switch case); the
mixer device list's real 125 % geometry (no 1366×768 panel here).

---

## 11a. Status — Phase 3 (accessibility and DPI), 2026-12-04

The Phase 3 pass on `feat/a11y-dpi` turned the P1/P2 keyboard and name items into
measurements instead of reasoning, using a new `a11yProbe` (walks
`nextItemInFocusChain()` and reads each stop's `QAccessible` role/name; sends real key
events to the root window). `ferrous_qt --verify` cases 330-348 now report:

- **140 Tab stops, 0 unnamed** (the probe's `QAccessible` name is what NVDA would hear);
  a 14-step real Tab walk lands on 15/15 named stops.
- Escape closes all seven dialogs (policy audited, then a real Escape key each); Return
  accepts a rename (same name, collection unchanged).
- 40 Tabs with Settings modal never leave the dialog (`0 of 40` outside its content).
- Page Down/Up moves a Settings pane's `contentY` (0 → 136 → 0): every scroll area is its
  own Tab stop and scrolls its own flickable, because Qt Quick does not scroll a wrapped
  form from the keyboard.
- 87 required contrast pairs, 0 below 4.5, in three themes (selected/hover fills
  composited as painted, Glass measured over its brightest blob).
- 125 % on 1366×768 (1092×614): Settings 760×566 and Pre-flight 900×566 fit and scroll.
  KDDW floating rects are clamped into the work area after a restore (grown outside →
  clamped inside, 1 rect changed).
- Reduced motion follows Windows' animation switch (`Theme.reduceMotion` / `animMs` 0).

Still unverified, and the owner checklist in `docs/VALIDATION.md` §D exists for it: NVDA
itself, mixed DPI across two monitors (KI-21), a 4K panel at 100 %, Windows
high-contrast themes, and 150 % on 1366×768, where the Properties empty-state body and
the Performance table clip at the default dock split until the splitter is dragged (the
mixer switches to a compact strip so its controls stay reachable).

---

## 12. Files touched by this audit

None, other than this document. `docs/README.md` gains one index line.
