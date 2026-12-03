# Soundboard QML component

Ported from the egui Soundboard dock (`app/src/app.rs:4456-4793`, inventory row
`docs/QT-UI-INVENTORY.md`). This is a self-contained QML slice: there is no
audio-backend wiring in the components, and no Rust files were touched.

> **Integrated in the Qt shell.** The three production files are registered in
> `ui-qt/CMakeLists.txt`, and the shell declares the closed-by-default
> `soundboard` dock (`dw-soundboard`, View → Soundboard) with
> `columns: 4`, `rows: 4`, `seedDemoPads: false`. Until the Rust audio backend
> exists, `ui-qt/soundboardstore.h/.cpp` logs the play/release/stop signals and
> persists the pad model to a temp JSON document. See `ui-qt/README.md`
> § “Soundboard dock (stub audio)” for the live wiring and follow-up hook. The
> integration notes at the end of this file are kept as the original component
> design record; steps 1–4 are done.

## Files

| File | Purpose |
|---|---|
| `ui-qt/SoundboardPad.qml` | One pad: label, sound name/slot, colour, hotkey badge, playing/pressed animation, momentary/latch/toggle gesture. |
| `ui-qt/SoundboardPanel.qml` | Responsive scrolling grid, header (add / edit mode / stop all), footer status, pad model, inline editor host, local hotkey matching. |
| `ui-qt/PadEditor.qml` | Inline editor for label, sound name, sound slot, hotkey, hold mode, retrigger policy, volume, colour and remove. Emits a patch object. |
| `ui-qt/SoundboardPreview.qml` | Standalone 900×600 preview and automated verification harness. Not part of the production dock manifest. |

All four use the existing `Theme` singleton, `FerrousButton` and
`GlassBackdrop` from `FerrousShell`. No existing shell file was modified.

## Visual behaviour

- Pads use the egui geometry: a 4-column default grid, 96 px minimum pad width,
  pad height clamped to 44-64 px, 6 px gap. Narrow docks reduce the column count
  automatically; `rows` sizes the cells so that many rows fit the viewport.
- A custom pad colour is multiplied by 0.55, as in `app.rs:4497`.
- Playing pads brighten by 25 %, get a 2 px `Theme.ok` border and a small
  animated level indicator. Hover brightens by 10 %; pressed brightens by 14 %
  and scales to 97.5 %. Selected pads use the shell text colour; edit mode adds
  a small pencil badge and makes the whole pad open the editor.
- `SOUNDBOARD`, `EDIT PAD` and the footer use the same uppercase, letter-spaced
  captions as Scenes/Sources/Performance.
- The header buttons are compact `FerrousButton`s (`+`, `✎`, `■`) with
  tooltips. Right-clicking a pad opens Edit / Preview / Remove.

## Hold modes

`holdMode` is the pad gesture. It maps onto the Rust `PlayMode` and
`Retrigger` enums at the audio boundary:

| `holdMode` | Gesture | Rust mapping |
|---|---|---|
| `momentary` | Plays only while the pointer/key is down; release stops it. | `PlayMode::Hold` |
| `latch` | One-shot: each press (re)triggers; release is ignored. `retrigger` controls an already-playing copy. | `PlayMode::OneShot` + `Retrigger` |
| `toggle` | Looping: press starts, the next press stops. | `PlayMode::Loop` + `Retrigger::StopIfPlaying` |

`retrigger` values are `restart`, `overlap` and `stop`
(`Retrigger::Restart`, `::Overlap`, `::StopIfPlaying`).

## Component API

### `SoundboardPanel`

Properties:

| Property | Default | Meaning |
|---|---|---|
| `columns` | `4` | Requested columns. The panel reduces this if the dock is too narrow; `0` means fit from `padMinWidth`. |
| `rows` | `4` | Requested visible rows used for cell height; `0` derives height from width only. |
| `padMinWidth` | `96` | Minimum pad width. |
| `padMinHeight` / `padMaxHeight` | `44` / `64` | Pad height clamp, matching the egui pads. |
| `padGap` | `6` | Grid gap. |
| `defaultHoldMode` | `"latch"` | Hold mode for newly added pads. |
| `editMode` | `false` | When true, clicking a pad opens the editor instead of playing it. |
| `selectedPadId` | `""` | The pad currently shown in the editor. |
| `editorOpen` | `false` | Whether the inline editor is visible. |
| `padCount` / `playingCount` | read-only | Current totals. |
| `pads` | read-only `ListModel` | Roles: `padId`, `label`, `soundName`, `soundSlot`, `hotkey`, `color`, `holdMode`, `retrigger`, `volume`, `playing`. |
| `seedDemoPads` | `false` | Preview/demo only. Production must leave this false and call `setPads()` with settings. |

Signals (the future audio backend binds these):

```qml
signal padTriggered(var pad)      // full pad object; start playback
signal padReleased(string padId)  // stop a momentary/toggle pad
signal padAdded(var pad)          // persist the new pad
signal padRemoved(string padId)   // persist the deletion
signal padPatched(var patch)      // persist the edited fields
signal stopAllRequested()         // stop every voice
signal browseRequested(string padId) // open a file picker for this pad
```

Functions:

```qml
setPads(array)                 // replace the model from settings
addPad(object?)                // append and open the editor; emits padAdded
removePad(padId)               // remove; emits padRemoved
applyPatch(patch)              // merge fields; emits padPatched
openEditor(padId) / closeEditor()
setPadPlaying(padId, playing)  // drive the pad visual from real playback
triggerPad(padId) / pressPad(padId) / releasePad(padId) / stopPad(padId)
stopAll()                      // clear playing flags; emits stopAllRequested
padById(padId) / indexOfPad(padId) / padItem(padId)
```

The panel does not create audio. When the engine actually starts or stops a
voice, call `setPadPlaying(id, true/false)` so latch/loop pads reflect real
state.

### `SoundboardPad`

Properties: `padId`, `label`, `soundName`, `soundSlot`, `hotkey`, `padColor`,
`hasCustomColor`, `holdMode`, `retrigger`, `playing`, `selected`, `editMode`,
`held`; read-only `active`, `momentary`, `toggle`.

Signals: `triggered(string padId, string holdMode)`, `released(string padId)`,
`editRequested(string padId)`, `contextRequested(string padId, real x, real y)`.

Functions: `beginPress()` / `endPress()` (the same state machine used by the
pointer, keyboard and verification harness).

### `PadEditor`

Properties: `padId`, `padLabel`, `soundName`, `soundSlot`, `hotkey`,
`padColor`, `holdMode`, `retrigger`, `volume`, `confirmRemove`, `original`,
read-only `hasFocus` and `swatches`.

Signals:

```qml
signal patchApplied(var patch)
signal removeRequested(string padId)
signal previewRequested(string padId)
signal browseRequested(string padId)
signal closed()
```

Patch object emitted by Apply:

```js
{
  padId: "pad-2",
  label: "Applause (Big)",
  soundName: "applause.ogg",
  soundSlot: "2",
  hotkey: "Ctrl+2",
  color: "#e5484d",   // "" = theme default
  holdMode: "toggle", // momentary | latch | toggle
  retrigger: "stop",  // restart | overlap | stop
  volume: 1.25        // 0.0 - 2.0 linear
}
```

`soundSlot` is a UI-only 1-16 slot. `soundName` is the display/file string used
by the editor; the real backend should store the absolute path (the egui
`SoundPad.file`) here or add an explicit `file` role when wiring settings.

## Standalone preview

The module cannot be rebuilt from CMake for this task because `ui-qt/CMakeLists.txt`
must not be edited. Verification therefore stages the existing singletons and
the four new components into a throwaway module under `ui-qt/build/verify/soundboard`,
which is build output and git-ignored:

```powershell
cd ui-qt
$stage = "build/verify/soundboard/FerrousShell"
New-Item -ItemType Directory -Force -Path $stage | Out-Null
Copy-Item Theme.qml, FerrousButton.qml, GlassBackdrop.qml, SoundboardPad.qml, SoundboardPanel.qml, PadEditor.qml, SoundboardPreview.qml -Destination $stage -Force
@"
module FerrousShell
singleton Theme 1.0 Theme.qml
FerrousButton 1.0 FerrousButton.qml
GlassBackdrop 1.0 GlassBackdrop.qml
SoundboardPad 1.0 SoundboardPad.qml
SoundboardPanel 1.0 SoundboardPanel.qml
PadEditor 1.0 PadEditor.qml
SoundboardPreview 1.0 SoundboardPreview.qml
"@ | Set-Content -Encoding ASCII "$stage/qmldir"

$env:PATH = "D:\Qt\6.8.3\msvc2022_64\bin;$env:PATH"
$env:QT_QUICK_CONTROLS_STYLE = "Basic"
qml -I build/verify/soundboard SoundboardPreview.qml
```

The `Theme.qml`, `FerrousButton.qml` and `GlassBackdrop.qml` copies in the
verification module are duplicates of the shell files. They are only there to
satisfy `import FerrousShell` without editing CMake. Once the three production
QML files are added to `qt_add_qml_module` (see below), this duplication is no
longer needed: build the module and run
`qml -I ui-qt/build ui-qt/SoundboardPreview.qml` (or set
`QML_IMPORT_PATH=ui-qt/build`).

### Automated evidence

`SoundboardPreview.qml` accepts arguments after `--` (required by `qml.exe`),
opens the same 900×600 window, exercises the public pad state machine, writes
five screenshots with `grabToImage`, prints a JSON result and quits:

```powershell
cd ui-qt
qml -I build/verify/soundboard SoundboardPreview.qml -- `
    --verify --verify-dir "D:/Kelbo AI Dashboard Projects/FerrousStudio/ui-qt/build/verify/soundboard/shots"
```

Last run (Qt 6.8.3 MSVC 2022, Basic controls style):

```text
[soundboard-verify] RESULTS PASS
{"padsRender":true,"gridColumns":true,"editorWasOpen":true,
 "editedLabel":true,"editedColor":true,"editedHoldMode":true,
 "editedRetrigger":true,"stopAll":true,"momentaryPress":true,
 "momentaryRelease":true,"latchPress":true,
 "latchReleaseKeepsPlaying":true,"togglePress":true,
 "toggleReleaseKeepsPlaying":true,"toggleSecondPressStops":true}
```

Screenshots in `ui-qt/build/verify/soundboard/shots/`:

| Screenshot | Shows |
|---|---|
| `01-grid.png` | Eight pads in the 4-column grid, header and footer. |
| `02-pressed-pad.png` | Air Horn held in momentary mode: bright fill, green border, level bars, `1 playing`. |
| `03-editor-open.png` | Inline editor open for Applause with label/colour/hotkey/slot/mode/volume. |
| `04-editor-applied.png` | Patched label `Applause (Big)`, red pad, `Ctrl+2` badge, `Toggle` selected. |
| `05-stopped.png` | `stopAll()` applied; no playing pads. |

The verification run moves the OS cursor to `(0, 0)` before launching so hover
does not tint a button in the captures. `verification.log` contains the raw
capture and result output.

Note for future edits: Qt 6.8.3's `qml.exe` silently fails to create a root
object when a `font.pixelSize` is a fractional literal (for example `9.5`).
The components use integer pixel sizes throughout.

## Integration steps

1. **Register the production QML files** in `ui-qt/CMakeLists.txt`'s existing
   `qt_add_qml_module(ferrous_qt ... QML_FILES ...)` list:

   ```cmake
   SoundboardPad.qml
   SoundboardPanel.qml
   PadEditor.qml
   ```

   `SoundboardPreview.qml` is a development harness; leave it out of the
   production module unless a debug preview is wanted.

2. **Add the dock widget** in `ui-qt/Main.qml` inside `KDDW.DockingArea`:

   ```qml
   KDDW.DockWidget {
       id: soundboardDw
       uniqueName: "soundboard"
       title: "Soundboard"
       objectName: "dw-soundboard"

       SoundboardPanel {
           id: soundboardPanel
           columns: 4
           rows: 4
           seedDemoPads: false
           // Wire these to the audio bridge / settings later:
           // onPadTriggered: function (pad) { ... }
           // onPadReleased: function (padId) { ... }
           // onStopAllRequested: { ... }
           // onPadAdded: function (pad) { ... }
           // onPadRemoved: function (padId) { ... }
           // onPadPatched: function (patch) { ... }
           // onBrowseRequested: function (padId) { ... }
       }
   }
   ```

3. **Placement and initial size.** The egui presets do not include Soundboard
   (it is opened from View → Docks), so the parity-correct default is to keep it
   out of `buildDefaultLayout()` until the user opens it. When it is added to
   the default layout, use the wide bottom-right group and the 640×380 wide
   float size:

   ```qml
   // In buildDefaultLayout(), after the stats/performance group exists:
   dockArea.addDockWidget(soundboardDw, KDDW.KDDockWidgets.Location_OnRight,
                          mixerDw, Qt.size(640, 0));
   statsDw.addDockWidgetAsTab(soundboardDw);
   ```

   If it should be a default tab alongside Stats/Performance instead, use
   `statsDw.addDockWidgetAsTab(soundboardDw)` without the separate
   `addDockWidget`; the wide 640×380 size then applies when the group (or the
   dock) is floated. The panel adapts down to a 340 px float.

4. **Teach the layout adapter about the id** in
   `ui-qt/docklayoutcontroller.cpp`:

   - add `if (name == QStringLiteral("soundboard")) return QStringLiteral("Soundboard");`
     to `dockTitle()`;
   - add `QStringLiteral("soundboard")` to `DockLayoutController::panelNames()`.

   Without these two entries, saving/restoring the layout ignores the new dock.
   If a View menu lists docks, add a Soundboard toggle there as well.

5. **Bind the backend** once the audio FFI exists:

   - `onPadTriggered(pad)` → play the pad; `pad.padId` is stable, `pad.soundName`
     is the file/display string, `pad.holdMode` is the gesture.
   - `onPadReleased(padId)` → release a momentary voice or stop a toggle.
   - `onStopAllRequested()` → engine stop-all.
   - `onPadPatched(patch)` / `onPadAdded(pad)` / `onPadRemoved(padId)` → update
     `SoundboardSettings.pads` and save settings.
   - `onBrowseRequested(padId)` → native file picker; then
     `soundboardPanel.applyPatch({ padId: padId, soundName: path })`.
   - When the engine reports real playback changes, call
     `soundboardPanel.setPadPlaying(padId, playing)`.

No Rust code or settings schema changes are required for this component. The
existing `SoundPad` fields map 1:1 as described above.
