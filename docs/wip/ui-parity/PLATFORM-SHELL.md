# Platform shell: tray, issue reporter, drag-and-drop, clipboard image

Status: implemented on `ui/modern-shell` (2026-12-07). Scope is additive: no new GPU work,
no change to `EngineBridge`, `VerifyHarness.qml`, the Mixer/StatusBar/Preview panels, the
texture/studio/vertical/projector lane, or `crates/`.

## 1. What shipped

| Feature | Entry point | Owner |
| --- | --- | --- |
| System tray menu | notification area icon | `ui-qt/traycontroller.*` + `TrayController` context property |
| Tray Show/Hide | tray icon click, menu | `TrayController::toggleWindow/showWindow/hideWindow` |
| Tray record/stream | tray menu actions | `ControlsBridge::startRecord/stopRecord/startStream("{}")/stopStream` |
| Close to tray | View menu → **Close to tray** (checkable), tray menu | `TrayController::closeToTray` (persisted, default off) |
| Report a problem | View → Session → **Report a problem…**, command palette | `ui-qt/ReportProblemDialog.qml` over `diagnosticsBridge` |
| Drag files onto Sources | drop on the Sources dock | `ui-qt/SourcesPanel.qml` (`DropArea` + `addLocalFile(s)`) |
| Paste image as source | View → **Paste image as source**, command palette | `ClipboardBridge` + `SourcesPanel.addLocalFile` |

Close behaviour is unchanged unless the preference is on: `Main.qml` only intercepts
`ApplicationWindow::closing` when `trayBridge.available && trayBridge.closeToTray`; the event
is otherwise left alone.

## 2. New context properties and QML types

`main.cpp`:

- `trayBridge` → `TrayController *` (new `ui-qt/traycontroller.h/.cpp`). Q_PROPERTYs:
  `available` (CONSTANT), `closeToTray` (read/write, persisted), `windowVisible`.
  Q_INVOKABLE: `showWindow()`, `hideWindow()`, `toggleWindow()`, `noteHiddenToTray()`.
  Signal: `quitRequested()` (Main.qml runs `Qt.quit()`).
- `clipboardBridge` → `ClipboardBridge *` (new `ui-qt/clipboardbridge.h/.cpp`). Q_PROPERTYs:
  `hasImage`, `lastSavedPath`, `lastError`. Q_INVOKABLE: `saveImagePng(prefix)`.
  Signals: `changed()`, `saved()`.

New QML module files (registered in `ui-qt/CMakeLists.txt`):

- `ShellActions.qml` — `pragma Singleton`; signals `reportProblemRequested()` and
  `pasteImageRequested()`, called from ViewMenu where Toolbar.qml (out of this lane) has no
  host signal. Main.qml listens and owns the dialogs.
- `ReportProblemDialog.qml` — a `FerrousDialog`; no bridge of its own.

No new context property was added to `EngineBridge` (not edited).

## 3. Tray wiring

`TrayController` owns one `QSystemTrayIcon` and one `QMenu` built from `QAction`s:

```
Show / Hide Ferrous Studio
────────────────────────────
Start/Stop recording
Start/Stop stream
────────────────────────────
Close to tray              (checkable, persisted)
────────────────────────────
Quit Ferrous Studio
```

- Show/Hide calls `QWindow::show()/hide()`, `raise()`, `requestActivate()`.
- Recording/stream actions call exactly the `ControlsBridge` methods the Session panel and
  toolbar call; labels and enabled state come from the live `OutputState`
  (`running` → Stop, `pending` → disabled with "starting…", otherwise Start).
- The tooltip is `Ferrous Studio — Idle`, or `Recording 00:12 · Streaming`, refreshed from
  `OutputState::changed` / `ControlsBridge::statusChanged` and a **1 Hz** `QTimer` that runs
  only while an output is starting/running (no other timer).
- Quit emits `quitRequested`; Main.qml calls `Qt.quit()` so the shell keeps one exit path.
- Icon: `:/ferrous.ico` (the same `app/windows/ferrous.ico` compiled into the `.rc`), now
  also registered as a Qt resource; fallback is the `icons/record.svg` sheet glyph and then
  `QGuiApplication::windowIcon()`. The window icon is set to the same resource in
  `main.cpp`.
- `QSystemTrayIcon`/`QMenu`/`QAction` live in Qt Widgets, so the app class in `main.cpp`
  changed from `QGuiApplication` to `QApplication`; colours, fonts, style, palette and RHI
  setup are unchanged, and `Qt6::Widgets` is linked explicitly.

Preference storage: `tray-settings.ini` in the app data dir (`tray/closeToTray`, default
false). Evidence/bench runs point it at `<verify-dir>/tray-settings.ini`, so a verify launch
never reads or writes the operator's choice.

## 4. Report a problem

`ReportProblemDialog`:

1. Opening calls `diagnosticsBridge.preview()` — the same consent preview as **Save
   diagnostics**, writes nothing.
2. **Save bundle** calls `diagnosticsBridge.writeBundle()` — the single write path; no zip
   or manifest logic is duplicated.
3. **Show in folder** calls `diagnosticsBridge.reveal()` (Explorer `/select` on the `.zip`).
4. **Open GitHub issues** calls
   `Qt.openUrlExternally("https://github.com/KelboLive/FerrousStudio/issues")`.
5. **Save diagnostics…** closes the reporter and opens the full `DiagnosticsDialog`
   (including its notes field) through `diagnosticsRequested`.

The copy states plainly: nothing is uploaded automatically, the bundle stays on this
computer, it is attached by the user, known secrets are removed before the `.zip` is
written, and the user should open the bundle before sharing.

The dialog is in the Preview panel's `modalOpen` guard, like the other `FerrousDialog`s.

## 5. Drag-and-drop file → source

`SourcesPanel.qml` adds a `DropArea` over the Sources dock plus a visual veil while a file
drag is over it.

- Only drags carrying **local `file:` URLs** are accepted
  (`drag.accepted = root.hasLocalFileUrls(drag)`), so KDDW tab drags and text/URL drags are
  not consumed and continue to the dock chrome.
- Multiple files are added one by one. The reason for the first refusal is left in the
  panel's existing `actionError` banner (and announced); successful drops clear it.
- No settings, no new dialog.

Extension mapping (from the engine catalog's own `image`/`media` entries):

| Extension | Kind | Field |
| --- | --- | --- |
| `.png .jpg .jpeg .bmp .gif .webp` | `image` | `path` |
| `.mp4 .mkv .mov .webm .avi .mp3 .wav .m4a .flac` | `media` | `input` |
| anything else | refused: "… is not an image or a supported media file" | — |

The config is built with `engineBridge.sourceDefaultJson(kind)` +
`engineBridge.editSourceField(base, kind, field, path)` and added through
`engineBridge.addSourceFromSource(kind, config, name)` — the same adapter `SourceEditor`
uses. If the catalog does not describe the kind, the drop is refused instead of creating an
unrenderable row. Source name is the file's base name.

## 6. Clipboard image → source

`ClipboardBridge::saveImagePng("clipboard")`:

- `QGuiApplication::clipboard()->image()`; null → `lastError = "The clipboard does not
  contain an image."`, the Sources banner carries the reason and a warning toast shows it
  (no silent failure).
- Writes `<config>/clipboard/clipboard-<yyyyMMdd-HHmmss>[-N].png`, where `<config>` is
  `FERROUS_CONFIG_DIR` when set (evidence runs) and `QStandardPaths::AppDataLocation`
  otherwise. Never overwrites.
- Returns the native path; `Main.pasteImageAsSource()` then calls
  `sourcesPanel.addLocalFile(path)`, opens/activates the Sources dock and shows a success
  toast. A failure to add surfaces the panel's banner reason in a toast.

`hasImage` follows `QClipboard::dataChanged`; nothing polls and nothing is read until the
command runs.

## 7. View menu and command palette

ViewMenu (Popup, accessible rows unchanged):

- top level after Appearance: **Paste image as source** → `ShellActions.pasteImage()`
- Session, directly after **Save diagnostics…**: **Report a problem…** →
  `ShellActions.reportProblem()`
- above Settings: **Close to tray** (checkable, disabled when no tray) →
  `trayBridge.closeToTray`

Command palette (`Main.paletteEntries` / `runPaletteEntry`):

- `report` — "Report a problem"
- `pasteimage` — "Paste image as source"

## 8. Build and files

`ui-qt/CMakeLists.txt`:

- `traycontroller.*`, `clipboardbridge.*` added to `qt_add_executable`
- `ShellActions.qml` (`QT_QML_SINGLETON_TYPE TRUE`) and `ReportProblemDialog.qml` added to
  `FERROUS_QML_FILES`
- `qt_add_resources(ferrous_qt "ferrous_app_icon" ... app/windows/ferrous.ico)`
- `Qt6::Widgets` added to `target_link_libraries`

## 9. Verification

No build or run was performed in this lane. Syntax was checked with Qt 6.8.3 `qmlformat`:

```
qmlformat --ignore-settings ui-qt/Main.qml
qmlformat --ignore-settings ui-qt/ViewMenu.qml
qmlformat --ignore-settings ui-qt/SourcesPanel.qml
qmlformat --ignore-settings ui-qt/ReportProblemDialog.qml
qmlformat --ignore-settings ui-qt/ShellActions.qml
```

Manual/CI checks after building:

1. Build the Qt shell with the usual CMake line; the icon-tint script and a11y lint still
   run. `Qt6Widgets.dll` must be in the deployed payload (it is now a link dependency).
2. Startup: tray icon present; hover says `Ferrous Studio — Idle`; menu has Show/Hide,
   Start/Stop recording, Start/Stop stream, Close to tray, Quit.
3. Tray Record/Stream: start from the tray, observe the toolbar and Session panel change to
   the running state and the tooltip gain `Recording …` / `Streaming`; stop from the panel
   and watch the tray label revert. This proves both routes share `ControlsBridge`.
4. Close to tray off (default): Alt+F4 quits as before. Turn it on in View or the tray,
   relaunch, confirm it persisted; Alt+F4 hides the window and one tray balloon appears.
   Tray Show restores the window; Quit exits. Turn it off and confirm close quits again.
5. Report: View → Session → Report a problem. Preview count/paths appear; Save bundle writes
   one zip and shows its path; Show in folder selects it in Explorer; Open GitHub issues
   opens the browser; **Save diagnostics…** switches to the full dialog. Confirm no upload
   and that the dialog copy says so.
6. Drop: drag a `.png` and an `.mp4` from Explorer onto Sources → two sources, named from
   the files, image/media kind and path/input set. Drag a `.txt` → banner says it is not
   supported and no source is added. Drag a KDDW dock tab over Sources → the tab still
   drags/re-docks (drop target does not accept it). Drop several mixed files → valid ones
   added, banner explains the first refusal.
7. Paste: copy an image, run View → Paste image as source (or the palette) → PNG under the
   config dir + an image source selected. Copy text instead → warning toast "The clipboard
   does not contain an image." and no source.
8. Smoke gate (not run here):
   `ui-qt\build\ferrous_qt.exe --verify --verify-dir ui-qt\build\verify`.
   Existing cases must stay green; tray/clipboard adds no overlay, no render pass and no
   polling timer at idle.
