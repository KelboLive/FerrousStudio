# Chrome (wave 2) - what was written, what has not been run

Branch `ui/chrome-wave2` from 8c9c8e3. Written without cargo, cmake or `--verify` (owner's instruction);
nothing here has been compiled. `docs/archive/UI-REDESIGN-COVERAGE.md` is deliberately **not** updated: no row
moves to landed until the gates have run.

## Surfaces

| Surface | Files | State |
|---|---|---|
| App bar | `Toolbar.qml` | rewritten: FERROUS, Collection/Profile chips, command entry, fps + dropped chips, REC chip (Record button while idle), View, overflow. No theme control, no scene chip, no engine chip (status bar owns it), no Stream button (overflow menu) |
| Theme + glass level | `AppearancePopover.qml`, View -> Appearance | same two `FerrousSegmented` rows, moved. Keys 1/2/3 unchanged |
| Command palette | `CommandPalette.qml`, `Main.qml` (`openPalette`, `paletteEntries`, `runPaletteEntry`, Ctrl+K) | new. Recent is session-only (not persisted) |
| Menus | `FerrousMenu*.qml` | new shared surface; View, overflow and panel menus use it |
| Dock header | `DockRail.qml` | 30 px (`Theme.rowDock`), bottom hairline, FerrousMenu |
| Status bar | `StatusBar.qml` | mono readings, divider, last action fades after 5 s (one-shot timer) |
| Dialog frame | `FerrousDialog.qml` | 52 px header and footer, named close key (`showClose`) |
| Toasts | `ToastHost.qml` | bottom centre, max 3, ok 4 s, warn persists, UNDO slot |
| Tab buttons | `TabBtn.qml` | 28 px |

## C++ (small, additive)

* `EngineBridge::collectionName / profileName` (read `ProfileStore`; chips are hidden when empty).
* `StatsBridge::engineFps / encoderDroppedFrames`; **-1 = no data**, the bar draws a dash.
  The stats sample only exists while the stats poll runs, so the chips can show a dash with the Stats dock closed.

## Verify cases rewritten (Main.qml)

216, 217, 218, 220, 222, 224, 226, 332, 333: the theme segments now live in the Appearance popover.
`toolbar.focusThemeButton / themeButtons / themeButtonRingWidth` keep their names and now delegate to it,
so 217/221/225 still log the same lines. The popover is opened one case before it is focused, and closed
before each screenshot or dialog. Screenshot names and count are unchanged (101, 103, 105, 340).

## Not checkable by reading

1. KDDW dock title bar and tab strip: they are KDDW's own QML, styled by `palette.*` in Main.qml only. A real restyle needs a C++ `ViewFactory`; not done.
2. `Popup.close()` is assumed synchronous before `captureRoot` (cases 333).
3. Menu items inside `FerrousMenu` keep Qt's keyboard model; the tab walk (case 332) now starts from View and passes the command entry and the overflow key.
4. Appearance and the palette are added to the WebView2 / VST3 airspace guards; unproven against a live browser dock.
5. Errors still show as persistent warn toasts (no banner component exists yet; the kit says errors are banners).
6. The palette's fuzzy match is substring + subsequence; it highlights only the first contiguous match.
7. Merge note: branch `a11y/pass` also edits Toolbar, StatusBar, DockRail and FerrousDialog; expect conflicts and resolve toward this branch's layout while keeping a11y's names (record Accessible.name, announce, editorHasFocus Return).
